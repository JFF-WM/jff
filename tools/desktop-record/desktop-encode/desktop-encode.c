/*
 * jff-desktop-encode: the GPU half of tools/desktop-record.py.
 *
 * desktop-record.py talks to the compositor, allocates the capture buffers
 * (dmabufs) and tells this program about them once. For every frame jff
 * finishes drawing it sends a short message
 * ("buffer N is ready, at this time"). This program imports that dmabuf into
 * VAAPI, converts it to NV12 on the GPU, encodes it on the GPU and muxes the
 * result. Pixels never reach the CPU.
 *
 *   dmabuf -> hwmap (DRM -> VAAPI) -> scale_vaapi (BGRx -> NV12) -> fps ->
 * h264/hevc/av1_vaapi
 *
 * Started by the recorder with one argument: the number of a connected
 * SOCK_SEQPACKET socket.
 *
 *   recorder -> helper: setup message + one dmabuf fd per buffer (SCM_RIGHTS)
 *   helper -> recorder: "OK\n" or "ERR <why>\n"
 *   recorder -> helper: frame messages (buffer index, time in microseconds
 * since the start) helper -> recorder: "OK\n" once the first frame went through
 * the GPU (or "ERR <why>\n"), so the recorder can fall back to the CPU path
 * before it has recorded much recorder -> helper: stop message (time of the
 * end), the last frame is held until then helper -> recorder: "DONE\n"
 */

#define _GNU_SOURCE
#include <fcntl.h>
#include <stdarg.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/types.h>
#include <unistd.h>

#include <libavcodec/avcodec.h>
#include <libavfilter/avfilter.h>
#include <libavfilter/buffersink.h>
#include <libavfilter/buffersrc.h>
#include <libavformat/avformat.h>
#include <libavutil/avutil.h>
#include <libavutil/buffer.h>
#include <libavutil/hwcontext.h>
#include <libavutil/hwcontext_drm.h>
#include <libavutil/opt.h>
#include <libavutil/pixfmt.h>
#include <libavutil/rational.h>

#define MAX_BUFS 8
#define MAGIC 0x4a464631u
#define MSG_SETUP 1u
#define MSG_FRAME 2u
#define MSG_STOP 3u
#define FOURCC_ARGB8888 0x34325241u /* "AR24" */

/* Keep in step with SETUP_FORMAT and FRAME_FORMAT in desktop-record.py. */
struct __attribute__((packed)) setup_msg {
  uint32_t kind, magic, width, height, fourcc, nbufs, nplanes, fps, qp;
  uint64_t modifier;
  uint32_t offsets[4], pitches[4];
  char codec[32], device[128], out[1024];
};

struct __attribute__((packed)) frame_msg {
  uint32_t kind, index;
  uint64_t ts_us;
};

struct ctx {
  int sock;
  int fds[MAX_BUFS];
  struct setup_msg s;
  off_t size;

  AVBufferRef *drm_dev, *drm_frames;
  AVFilterGraph *graph;
  AVFilterContext *src, *sink;
  AVCodecContext *enc;
  AVFormatContext *oc;
  AVStream *st;
};

static char errbuf[512];

static int fail(const char *what, int r) {
  char msg[AV_ERROR_MAX_STRING_SIZE] = "";
  if (r < 0)
    av_strerror(r, msg, sizeof msg);
  snprintf(errbuf, sizeof errbuf, "%s%s%s", what, r < 0 ? ": " : "", msg);
  return r < 0 ? r : -1;
}

static void reply(int sock, const char *fmt, ...) {
  char buf[640];
  va_list ap;
  va_start(ap, fmt);
  vsnprintf(buf, sizeof buf, fmt, ap);
  va_end(ap);
  (void)send(sock, buf, strlen(buf), MSG_NOSIGNAL);
}

static int recv_setup(int sock, struct setup_msg *s, int *fds, int *nfds) {
  struct iovec iov = {s, sizeof *s};
  char ctl[CMSG_SPACE(sizeof(int) * MAX_BUFS)];
  struct msghdr m = {0};
  m.msg_iov = &iov;
  m.msg_iovlen = 1;
  m.msg_control = ctl;
  m.msg_controllen = sizeof ctl;
  ssize_t n = recvmsg(sock, &m, MSG_CMSG_CLOEXEC);
  if (n != (ssize_t)sizeof *s)
    return -1;
  *nfds = 0;
  for (struct cmsghdr *c = CMSG_FIRSTHDR(&m); c; c = CMSG_NXTHDR(&m, c)) {
    if (c->cmsg_level == SOL_SOCKET && c->cmsg_type == SCM_RIGHTS) {
      int count = (int)((c->cmsg_len - CMSG_LEN(0)) / sizeof(int));
      for (int i = 0; i < count && *nfds < MAX_BUFS; i++)
        memcpy(&fds[(*nfds)++], CMSG_DATA(c) + i * sizeof(int), sizeof(int));
    }
  }
  return 0;
}

/* The descriptor of a frame owns the descriptors it was given: close them when
 * it goes. */
static void free_desc(void *opaque, uint8_t *data) {
  AVDRMFrameDescriptor *d = (AVDRMFrameDescriptor *)data;
  (void)opaque;
  for (int i = 0; i < d->nb_objects; i++)
    close(d->objects[i].fd);
  av_free(d);
}

/* Wrap buffer `index` as a DRM_PRIME frame. Nothing is copied: it is the same
 * GPU memory. */
static AVFrame *make_frame(struct ctx *c, unsigned index, int64_t pts) {
  AVFrame *f = av_frame_alloc();
  AVDRMFrameDescriptor *d = av_mallocz(sizeof *d);
  int fd = fcntl(c->fds[index], F_DUPFD_CLOEXEC, 0);
  if (!f || !d || fd < 0) {
    av_frame_free(&f);
    av_free(d);
    if (fd >= 0)
      close(fd);
    return NULL;
  }
  d->nb_objects = 1;
  d->objects[0].fd = fd;
  d->objects[0].size = c->size;
  d->objects[0].format_modifier = c->s.modifier;
  d->nb_layers = 1;
  d->layers[0].format = c->s.fourcc;
  d->layers[0].nb_planes = (int)c->s.nplanes;
  for (unsigned p = 0; p < c->s.nplanes && p < 4; p++) {
    d->layers[0].planes[p].object_index = 0;
    d->layers[0].planes[p].offset = c->s.offsets[p];
    d->layers[0].planes[p].pitch = c->s.pitches[p];
  }
  f->format = AV_PIX_FMT_DRM_PRIME;
  f->width = (int)c->s.width;
  f->height = (int)c->s.height;
  f->data[0] = (uint8_t *)d;
  f->buf[0] = av_buffer_create((uint8_t *)d, sizeof *d, free_desc, NULL, 0);
  f->hw_frames_ctx = av_buffer_ref(c->drm_frames);
  f->pts = pts;
  if (!f->buf[0] || !f->hw_frames_ctx) {
    av_frame_free(&f);
    return NULL;
  }
  return f;
}

static int build_graph(struct ctx *c) {
  char desc[512];
  int r;
  c->graph = avfilter_graph_alloc();
  if (!c->graph)
    return fail("filter graph", AVERROR(ENOMEM));

  c->src = avfilter_graph_alloc_filter(c->graph, avfilter_get_by_name("buffer"),
                                       "in");
  if (!c->src)
    return fail("buffer source", AVERROR(ENOMEM));
  AVBufferSrcParameters *p = av_buffersrc_parameters_alloc();
  if (!p)
    return fail("buffer source parameters", AVERROR(ENOMEM));
  p->format = AV_PIX_FMT_DRM_PRIME;
  p->width = (int)c->s.width;
  p->height = (int)c->s.height;
  p->time_base = (AVRational){1, 1000000};
  p->hw_frames_ctx = c->drm_frames;
  r = av_buffersrc_parameters_set(c->src, p);
  av_free(p);
  if (r < 0)
    return fail("buffer source parameters", r);
  if ((r = avfilter_init_str(c->src, NULL)) < 0)
    return fail("buffer source", r);

  r = avfilter_graph_create_filter(&c->sink, avfilter_get_by_name("buffersink"),
                                   "out", NULL, NULL, c->graph);
  if (r < 0)
    return fail("buffer sink", r);

  /* start_time=0: a first frame that arrives late is held back to the start of
   * the file. */
  snprintf(desc, sizeof desc,
           "hwmap=derive_device=vaapi,"
           "scale_vaapi=w=trunc(iw/2)*2:h=trunc(ih/2)*2:format=nv12:"
           "out_color_matrix=bt709:out_range=tv,"
           "fps=fps=%u:start_time=0",
           c->s.fps);

  AVFilterInOut *outputs = avfilter_inout_alloc();
  AVFilterInOut *inputs = avfilter_inout_alloc();
  if (!outputs || !inputs) {
    avfilter_inout_free(&outputs);
    avfilter_inout_free(&inputs);
    return fail("filter graph", AVERROR(ENOMEM));
  }
  outputs->name = av_strdup("in");
  outputs->filter_ctx = c->src;
  outputs->pad_idx = 0;
  outputs->next = NULL;
  inputs->name = av_strdup("out");
  inputs->filter_ctx = c->sink;
  inputs->pad_idx = 0;
  inputs->next = NULL;
  r = avfilter_graph_parse_ptr(c->graph, desc, &inputs, &outputs, NULL);
  avfilter_inout_free(&inputs);
  avfilter_inout_free(&outputs);
  if (r < 0)
    return fail("filter graph (is VAAPI available for this GPU?)", r);
  if ((r = avfilter_graph_config(c->graph, NULL)) < 0)
    return fail("filter graph config", r);
  return 0;
}

static int build_encoder(struct ctx *c) {
  int r;
  const AVCodec *codec = avcodec_find_encoder_by_name(c->s.codec);
  if (!codec)
    return fail("no such encoder (needs an ffmpeg built with VAAPI)", 0);
  AVBufferRef *hwframes = av_buffersink_get_hw_frames_ctx(c->sink);
  if (!hwframes)
    return fail("the filter graph made no VAAPI frames", 0);

  c->enc = avcodec_alloc_context3(codec);
  if (!c->enc)
    return fail("encoder", AVERROR(ENOMEM));
  c->enc->width = av_buffersink_get_w(c->sink);
  c->enc->height = av_buffersink_get_h(c->sink);
  c->enc->pix_fmt = AV_PIX_FMT_VAAPI;
  c->enc->time_base = av_buffersink_get_time_base(c->sink);
  c->enc->framerate = (AVRational){(int)c->s.fps, 1};
  c->enc->sample_aspect_ratio = (AVRational){1, 1};
  c->enc->gop_size = (int)c->s.fps * 2;
  c->enc->max_b_frames = 0;
  c->enc->hw_frames_ctx = av_buffer_ref(hwframes);
  c->enc->global_quality = (int)c->s.qp;
  (void)av_opt_set(c->enc->priv_data, "rc_mode", "CQP", 0);

  r = avformat_alloc_output_context2(&c->oc, NULL, NULL, c->s.out);
  if (r < 0)
    return fail("output file", r);
  if (c->oc->oformat->flags & AVFMT_GLOBALHEADER)
    c->enc->flags |= AV_CODEC_FLAG_GLOBAL_HEADER;
  if ((r = avcodec_open2(c->enc, codec, NULL)) < 0)
    return fail("opening the encoder", r);

  c->st = avformat_new_stream(c->oc, NULL);
  if (!c->st)
    return fail("output stream", AVERROR(ENOMEM));
  if ((r = avcodec_parameters_from_context(c->st->codecpar, c->enc)) < 0)
    return fail("stream parameters", r);
  c->st->time_base = c->enc->time_base;
  c->st->avg_frame_rate = c->enc->framerate;
  if (!(c->oc->oformat->flags & AVFMT_NOFILE) &&
      (r = avio_open(&c->oc->pb, c->s.out, AVIO_FLAG_WRITE)) < 0)
    return fail("opening the output file", r);
  if ((r = avformat_write_header(c->oc, NULL)) < 0)
    return fail("writing the file header", r);
  return 0;
}

static int setup(struct ctx *c) {
  int r;
  c->size = lseek(c->fds[0], 0, SEEK_END);
  if (c->size <= 0)
    c->size = (off_t)c->s.pitches[0] * c->s.height;

  r = av_hwdevice_ctx_create(&c->drm_dev, AV_HWDEVICE_TYPE_DRM, c->s.device,
                             NULL, 0);
  if (r < 0)
    return fail("opening the DRM device", r);
  c->drm_frames = av_hwframe_ctx_alloc(c->drm_dev);
  if (!c->drm_frames)
    return fail("DRM frames", AVERROR(ENOMEM));
  AVHWFramesContext *fc = (AVHWFramesContext *)c->drm_frames->data;
  fc->format = AV_PIX_FMT_DRM_PRIME;
  fc->sw_format =
      c->s.fourcc == FOURCC_ARGB8888 ? AV_PIX_FMT_BGRA : AV_PIX_FMT_BGR0;
  fc->width = (int)c->s.width;
  fc->height = (int)c->s.height;
  if ((r = av_hwframe_ctx_init(c->drm_frames)) < 0)
    return fail("DRM frames", r);

  if ((r = build_graph(c)) < 0)
    return r;
  return build_encoder(c);
}

static int encode(struct ctx *c, AVFrame *f) {
  int r = avcodec_send_frame(c->enc, f);
  if (r < 0)
    return fail("sending a frame to the encoder", r);
  AVPacket *pkt = av_packet_alloc();
  if (!pkt)
    return fail("packet", AVERROR(ENOMEM));
  while ((r = avcodec_receive_packet(c->enc, pkt)) >= 0) {
    pkt->stream_index = c->st->index;
    av_packet_rescale_ts(pkt, c->enc->time_base, c->st->time_base);
    r = av_interleaved_write_frame(c->oc, pkt);
    if (r < 0) {
      av_packet_free(&pkt);
      return fail("writing a packet", r);
    }
  }
  av_packet_free(&pkt);
  if (r != AVERROR(EAGAIN) && r != AVERROR_EOF)
    return fail("receiving a packet", r);
  return 0;
}

/* Everything the filter graph has ready goes to the encoder. */
static int drain(struct ctx *c) {
  AVFrame *out = av_frame_alloc();
  int r = 0;
  if (!out)
    return fail("frame", AVERROR(ENOMEM));
  for (;;) {
    r = av_buffersink_get_frame(c->sink, out);
    if (r == AVERROR(EAGAIN) || r == AVERROR_EOF) {
      r = 0;
      break;
    }
    if (r < 0) {
      r = fail("filtering a frame", r);
      break;
    }
    r = encode(c, out);
    av_frame_unref(out);
    if (r < 0)
      break;
  }
  av_frame_free(&out);
  return r;
}

static int finish(struct ctx *c, int64_t end_us) {
  int r;
  /* The last picture is held until the time of the stop, so a still screen at
   * the end is not cut off. */
  if ((r = av_buffersrc_close(c->src, end_us, 0)) < 0)
    return fail("closing the filter graph", r);
  if ((r = drain(c)) < 0)
    return r;
  if ((r = encode(c, NULL)) < 0)
    return r;
  if ((r = av_write_trailer(c->oc)) < 0)
    return fail("writing the file trailer", r);
  return 0;
}

int main(int argc, char **argv) {
  struct ctx c;
  int nfds = 0;
  memset(&c, 0, sizeof c);
  if (argc < 2)
    return 2;
  c.sock = atoi(argv[1]);
  av_log_set_level(AV_LOG_ERROR);

  if (recv_setup(c.sock, &c.s, c.fds, &nfds) < 0 || c.s.kind != MSG_SETUP ||
      c.s.magic != MAGIC || nfds != (int)c.s.nbufs || nfds < 1 ||
      c.s.nplanes < 1 || c.s.nplanes > 4 || c.s.fps < 1) {
    reply(c.sock, "ERR bad setup message\n");
    return 1;
  }
  c.s.codec[sizeof c.s.codec - 1] = 0;
  c.s.device[sizeof c.s.device - 1] = 0;
  c.s.out[sizeof c.s.out - 1] = 0;

  if (setup(&c) < 0) {
    reply(c.sock, "ERR %s\n", errbuf);
    return 1;
  }
  reply(c.sock, "OK\n");

  int first = 1;
  int64_t last_ts = 0;
  for (;;) {
    struct frame_msg m;
    ssize_t n = recv(c.sock, &m, sizeof m, 0);
    /* A recorder that is gone is the same as one that stopped now. */
    if (n != (ssize_t)sizeof m || m.kind == MSG_STOP) {
      int64_t end = n == (ssize_t)sizeof m ? (int64_t)m.ts_us : last_ts;
      if (finish(&c, end) < 0) {
        reply(c.sock, "ERR %s\n", errbuf);
        return 1;
      }
      reply(c.sock, "DONE\n");
      return 0;
    }
    if (m.kind != MSG_FRAME || m.index >= c.s.nbufs)
      continue;
    last_ts = (int64_t)m.ts_us;
    AVFrame *f = make_frame(&c, m.index, last_ts);
    if (!f) {
      reply(c.sock, "ERR out of memory\n");
      return 1;
    }
    int r = av_buffersrc_add_frame_flags(c.src, f, AV_BUFFERSRC_FLAG_KEEP_REF);
    av_frame_free(&f);
    if (r < 0 || drain(&c) < 0) {
      if (r < 0)
        fail(
            "importing the buffer into VAAPI (the GPU may not take this dmabuf "
            "modifier, try --linear)",
            r);
      reply(c.sock, "ERR %s\n", errbuf);
      return 1;
    }
    if (first) {
      first = 0;
      reply(c.sock, "OK\n");
    }
  }
}
