/*
 * Native FFmpeg low-latency H.264 encoder for jff window-stream.
 *
 * Supports two paths:
 *   1. GPU VAAPI zero-copy path: DRM_PRIME dmabuf -> hwmap(vaapi) ->
 * scale_vaapi (NV12 BT.709) -> h264_vaapi
 *   2. CPU fallback path: RGBA -> sws_scale (YUV420P BT.709) -> libx264
 * (ultrafast + zerolatency)
 *
 * Both paths disable B-frames (max_b_frames = 0) and global headers so every
 * packet is an Annex-B Access Unit with inline SPS/PPS on keyframes.
 */

#define _GNU_SOURCE
#include <fcntl.h>
#include <stdarg.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

#include <libavcodec/avcodec.h>
#include <libavfilter/avfilter.h>
#include <libavfilter/buffersink.h>
#include <libavfilter/buffersrc.h>
#include <libavutil/avutil.h>
#include <libavutil/buffer.h>
#include <libavutil/hwcontext.h>
#include <libavutil/hwcontext_drm.h>
#include <libavutil/opt.h>
#include <libavutil/pixfmt.h>
#include <libavutil/rational.h>
#include <libswscale/swscale.h>

#define FOURCC_ARGB8888 0x34325241u /* "AR24" */

/* Seconds between periodic IDRs. Clients can also request one at any time
 * (see ws.rs), so this only bounds recovery from undetected decoder errors. */
#define GOP_SECONDS 5

/* Latency-oriented VBV size in bits: ~100 ms of video, but never less than
 * three average frames so an IDR is not starved at low fps. */
static int vbv_bits(int64_t bps, int fps) {
  int64_t by_time = bps / 10;
  int64_t by_frames = fps > 0 ? (bps * 3) / fps : 0;
  int64_t v = by_time > by_frames ? by_time : by_frames;
  return v > INT32_MAX ? INT32_MAX : (int)v;
}

typedef void (*JffPacketCb)(void *user, const uint8_t *data, size_t len,
                            int is_key, int64_t pts_us);

struct JffStreamEnc {
  int is_vaapi;
  int src_w;
  int src_h;
  int out_w;
  int out_h;
  int64_t last_pts;
  int has_last_pts;

  /* VAAPI path */
  AVBufferRef *drm_dev;
  AVBufferRef *drm_frames;
  AVFilterGraph *graph;
  AVFilterContext *fsrc;
  AVFilterContext *fsink;
  AVFrame *filtered;

  /* CPU path */
  struct SwsContext *sws;
  AVFrame *yuv;

  /* Common */
  AVCodecContext *enc;
  AVPacket *pkt;
  char codec_name[32];
  int fps_hint;

  /* How the VAAPI encoder was opened, to open it again at another bitrate. */
  int va_profile;
  int va_low_power;
  const char *va_rc_mode;
};

const char *jff_stream_enc_name(const struct JffStreamEnc *e) {
  return e ? e->codec_name : "";
}

void jff_stream_enc_extradata(const struct JffStreamEnc *e,
                              const uint8_t **data, size_t *len) {
  if (!e || !e->enc || !e->enc->extradata || e->enc->extradata_size <= 0) {
    *data = NULL;
    *len = 0;
    return;
  }
  *data = e->enc->extradata;
  *len = (size_t)e->enc->extradata_size;
}

static void set_err(char *err, size_t cap, const char *what, int r) {
  if (!err || cap == 0)
    return;
  if (r < 0) {
    char msg[AV_ERROR_MAX_STRING_SIZE] = "";
    av_strerror(r, msg, sizeof msg);
    snprintf(err, cap, "%s: %s", what, msg);
  } else {
    snprintf(err, cap, "%s", what);
  }
}

static void free_drm_desc(void *opaque, uint8_t *data) {
  AVDRMFrameDescriptor *d = (AVDRMFrameDescriptor *)data;
  (void)opaque;
  for (int i = 0; i < d->nb_objects; i++) {
    if (d->objects[i].fd >= 0)
      close(d->objects[i].fd);
  }
  av_free(d);
}

void jff_stream_enc_close(struct JffStreamEnc *e) {
  if (!e)
    return;
  av_packet_free(&e->pkt);
  av_frame_free(&e->filtered);
  av_frame_free(&e->yuv);
  if (e->sws)
    sws_freeContext(e->sws);
  avcodec_free_context(&e->enc);
  avfilter_graph_free(&e->graph);
  av_buffer_unref(&e->drm_frames);
  av_buffer_unref(&e->drm_dev);
  free(e);
}

static int drain_packets(struct JffStreamEnc *e, JffPacketCb cb, void *user,
                         char *err, size_t err_cap) {
  int r;
  while ((r = avcodec_receive_packet(e->enc, e->pkt)) >= 0) {
    int is_key = (e->pkt->flags & AV_PKT_FLAG_KEY) != 0;
    cb(user, e->pkt->data, (size_t)e->pkt->size, is_key, e->pkt->pts);
    av_packet_unref(e->pkt);
  }
  if (r != AVERROR(EAGAIN) && r != AVERROR_EOF) {
    set_err(err, err_cap, "receiving encoded H.264 packet", r);
    return -1;
  }
  return 0;
}

static int64_t next_monotonic_pts(struct JffStreamEnc *e, int64_t pts_us) {
  if (e->has_last_pts && pts_us <= e->last_pts)
    pts_us = e->last_pts + 1;
  e->last_pts = pts_us;
  e->has_last_pts = 1;
  return pts_us;
}

static int build_vaapi_graph(struct JffStreamEnc *e, char *err,
                             size_t err_cap) {
  char desc[512];
  int r;
  e->graph = avfilter_graph_alloc();
  if (!e->graph) {
    set_err(err, err_cap, "failed to allocate filter graph", 0);
    return -1;
  }
  e->fsrc = avfilter_graph_alloc_filter(e->graph,
                                        avfilter_get_by_name("buffer"), "in");
  if (!e->fsrc) {
    set_err(err, err_cap, "failed to allocate buffer source", 0);
    return -1;
  }
  AVBufferSrcParameters *p = av_buffersrc_parameters_alloc();
  if (!p) {
    set_err(err, err_cap, "out of memory for buffer source params", 0);
    return -1;
  }
  p->format = AV_PIX_FMT_DRM_PRIME;
  p->width = e->src_w;
  p->height = e->src_h;
  p->time_base = (AVRational){1, 1000000};
  p->hw_frames_ctx = e->drm_frames;
  r = av_buffersrc_parameters_set(e->fsrc, p);
  av_free(p);
  if (r < 0) {
    set_err(err, err_cap, "setting buffer source parameters", r);
    return -1;
  }
  if ((r = avfilter_init_str(e->fsrc, NULL)) < 0) {
    set_err(err, err_cap, "initializing buffer source", r);
    return -1;
  }
  if ((r = avfilter_graph_create_filter(&e->fsink,
                                        avfilter_get_by_name("buffersink"),
                                        "out", NULL, NULL, e->graph)) < 0) {
    set_err(err, err_cap, "creating buffer sink", r);
    return -1;
  }

  snprintf(
      desc, sizeof desc,
      "hwmap=derive_device=vaapi,"
      "scale_vaapi=w=%d:h=%d:format=nv12:out_color_matrix=bt709:out_range=tv",
      e->out_w, e->out_h);

  AVFilterInOut *outputs = avfilter_inout_alloc();
  AVFilterInOut *inputs = avfilter_inout_alloc();
  if (!outputs || !inputs) {
    avfilter_inout_free(&outputs);
    avfilter_inout_free(&inputs);
    set_err(err, err_cap, "out of memory for filter graph endpoints", 0);
    return -1;
  }
  outputs->name = av_strdup("in");
  outputs->filter_ctx = e->fsrc;
  outputs->pad_idx = 0;
  outputs->next = NULL;
  inputs->name = av_strdup("out");
  inputs->filter_ctx = e->fsink;
  inputs->pad_idx = 0;
  inputs->next = NULL;

  r = avfilter_graph_parse_ptr(e->graph, desc, &inputs, &outputs, NULL);
  avfilter_inout_free(&inputs);
  avfilter_inout_free(&outputs);
  if (r < 0) {
    set_err(err, err_cap, "parsing VAAPI filter graph", r);
    return -1;
  }
  if ((r = avfilter_graph_config(e->graph, NULL)) < 0) {
    set_err(err, err_cap, "configuring VAAPI filter graph", r);
    return -1;
  }
  return 0;
}

static int try_open_vaapi(struct JffStreamEnc *e, const AVCodec *codec,
                          AVBufferRef *hwframes, int fps_hint, int bitrate_kbps,
                          int qp, const char *rc_mode, int profile,
                          int low_power, char *err, size_t err_cap) {
  AVCodecContext *ctx = avcodec_alloc_context3(codec);
  if (!ctx) {
    set_err(err, err_cap, "allocating VAAPI codec context", 0);
    return -1;
  }
  ctx->width = e->out_w;
  ctx->height = e->out_h;
  ctx->pix_fmt = AV_PIX_FMT_VAAPI;
  ctx->time_base = (AVRational){1, 1000000};
  ctx->framerate = (AVRational){fps_hint, 1};
  ctx->sample_aspect_ratio = (AVRational){1, 1};
  ctx->gop_size = fps_hint * GOP_SECONDS;
  ctx->max_b_frames = 0;
  ctx->hw_frames_ctx = av_buffer_ref(hwframes);

  (void)av_opt_set_int(ctx->priv_data, "async_depth", 1, 0);
  (void)av_opt_set_int(ctx->priv_data, "idr_interval", 0, 0);
  if (profile)
    (void)av_opt_set_int(ctx->priv_data, "profile", profile, 0);
  if (low_power)
    (void)av_opt_set_int(ctx->priv_data, "low_power", 1, 0);

  if (bitrate_kbps > 0 && strcmp(rc_mode, "CQP") != 0) {
    int64_t bps = (int64_t)bitrate_kbps * 1000;
    ctx->bit_rate = bps;
    ctx->rc_max_rate = strcmp(rc_mode, "CBR") == 0 ? bps : (bps * 6) / 5;
    ctx->rc_buffer_size = vbv_bits(bps, fps_hint);
  } else {
    ctx->global_quality = qp > 0 ? qp : 22;
  }
  if (rc_mode && rc_mode[0])
    (void)av_opt_set(ctx->priv_data, "rc_mode", rc_mode, 0);

  int r = avcodec_open2(ctx, codec, NULL);
  if (r < 0) {
    set_err(err, err_cap, "opening h264_vaapi", r);
    avcodec_free_context(&ctx);
    return -1;
  }
  e->enc = ctx;
  e->fps_hint = fps_hint;
  e->va_profile = profile;
  e->va_low_power = low_power;
  e->va_rc_mode = rc_mode;
  return 0;
}

/* Try High profile with VDENC (low_power), then High without it, then Main.
 * Drivers that lack a feature fail avcodec_open2() and we fall through. */
static int try_open_vaapi_variants(struct JffStreamEnc *e, const AVCodec *codec,
                                   AVBufferRef *hwframes, int fps_hint,
                                   int bitrate_kbps, int qp,
                                   const char *rc_mode, char *err,
                                   size_t err_cap) {
  static const struct {
    int profile;
    int low_power;
  } variants[] = {{100, 1}, {100, 0}, {77, 0}};
  for (size_t i = 0; i < sizeof variants / sizeof variants[0]; i++) {
    if (try_open_vaapi(e, codec, hwframes, fps_hint, bitrate_kbps, qp, rc_mode,
                       variants[i].profile, variants[i].low_power, err,
                       err_cap) == 0)
      return 0;
  }
  return -1;
}

struct JffStreamEnc *jff_stream_enc_open_vaapi(const char *device, int src_w,
                                               int src_h, int out_w, int out_h,
                                               uint32_t fourcc, int fps,
                                               int bitrate_kbps, int qp,
                                               char *err, size_t err_cap) {
  av_log_set_level(AV_LOG_ERROR);

  const AVCodec *codec = avcodec_find_encoder_by_name("h264_vaapi");
  if (!codec) {
    set_err(err, err_cap, "h264_vaapi encoder is not available in FFmpeg", 0);
    return NULL;
  }

  struct JffStreamEnc *e = calloc(1, sizeof *e);
  if (!e) {
    set_err(err, err_cap, "out of memory", 0);
    return NULL;
  }
  e->is_vaapi = 1;
  e->src_w = src_w;
  e->src_h = src_h;
  e->out_w = out_w;
  e->out_h = out_h;
  e->filtered = av_frame_alloc();
  e->pkt = av_packet_alloc();
  if (!e->filtered || !e->pkt) {
    set_err(err, err_cap, "out of memory", 0);
    jff_stream_enc_close(e);
    return NULL;
  }

  int r = av_hwdevice_ctx_create(&e->drm_dev, AV_HWDEVICE_TYPE_DRM, device,
                                 NULL, 0);
  if (r < 0) {
    set_err(err, err_cap, "opening DRM device for VAAPI", r);
    jff_stream_enc_close(e);
    return NULL;
  }

  e->drm_frames = av_hwframe_ctx_alloc(e->drm_dev);
  if (!e->drm_frames) {
    set_err(err, err_cap, "allocating DRM hwframes context", 0);
    jff_stream_enc_close(e);
    return NULL;
  }
  AVHWFramesContext *fc = (AVHWFramesContext *)e->drm_frames->data;
  fc->format = AV_PIX_FMT_DRM_PRIME;
  fc->sw_format = fourcc == FOURCC_ARGB8888 ? AV_PIX_FMT_BGRA : AV_PIX_FMT_BGR0;
  fc->width = src_w;
  fc->height = src_h;
  if ((r = av_hwframe_ctx_init(e->drm_frames)) < 0) {
    set_err(err, err_cap, "initializing DRM hwframes context", r);
    jff_stream_enc_close(e);
    return NULL;
  }

  if (build_vaapi_graph(e, err, err_cap) < 0) {
    jff_stream_enc_close(e);
    return NULL;
  }

  AVBufferRef *hwframes = av_buffersink_get_hw_frames_ctx(e->fsink);
  if (!hwframes) {
    set_err(err, err_cap, "VAAPI filter graph produced no hwframes", 0);
    jff_stream_enc_close(e);
    return NULL;
  }

  int fps_hint = fps > 0 ? fps : 60;
  int opened = 0;
  if (bitrate_kbps > 0) {
    opened = try_open_vaapi_variants(e, codec, hwframes, fps_hint, bitrate_kbps,
                                     qp, "VBR", err, err_cap) == 0 ||
             try_open_vaapi_variants(e, codec, hwframes, fps_hint, bitrate_kbps,
                                     qp, "CBR", err, err_cap) == 0 ||
             try_open_vaapi(e, codec, hwframes, fps_hint, bitrate_kbps, qp,
                            "auto", 0, 0, err, err_cap) == 0 ||
             try_open_vaapi(e, codec, hwframes, fps_hint, 0, qp, "CQP", 0, 0,
                            err, err_cap) == 0;
  } else {
    opened = try_open_vaapi_variants(e, codec, hwframes, fps_hint, 0, qp, "CQP",
                                     err, err_cap) == 0 ||
             try_open_vaapi(e, codec, hwframes, fps_hint, 0, qp, "auto", 0, 0,
                            err, err_cap) == 0;
  }
  if (!opened) {
    jff_stream_enc_close(e);
    return NULL;
  }
  snprintf(e->codec_name, sizeof e->codec_name, "%s", "h264_vaapi");

  return e;
}

int jff_stream_enc_push_dmabuf(struct JffStreamEnc *e, int fd, uint64_t size,
                               uint32_t nplanes, const uint32_t *offsets,
                               const uint32_t *pitches, uint32_t fourcc,
                               uint64_t modifier, int64_t pts_us, int force_idr,
                               JffPacketCb cb, void *user, char *err,
                               size_t err_cap) {
  if (!e || !e->is_vaapi) {
    set_err(err, err_cap, "not a VAAPI encoder", 0);
    return -1;
  }
  if (nplanes == 0 || nplanes > 4) {
    set_err(err, err_cap, "invalid dmabuf plane count", 0);
    return -1;
  }

  int dup_fd = fcntl(fd, F_DUPFD_CLOEXEC, 0);
  if (dup_fd < 0) {
    set_err(err, err_cap, "duplicating dmabuf fd", 0);
    return -1;
  }
  if (size == 0) {
    off_t end = lseek(dup_fd, 0, SEEK_END);
    size = end > 0 ? (uint64_t)end : (uint64_t)pitches[0] * (uint64_t)e->src_h;
  }

  AVFrame *in = av_frame_alloc();
  AVDRMFrameDescriptor *d = av_mallocz(sizeof *d);
  if (!in || !d) {
    av_frame_free(&in);
    av_free(d);
    close(dup_fd);
    set_err(err, err_cap, "out of memory for DRM frame", 0);
    return -1;
  }
  d->nb_objects = 1;
  d->objects[0].fd = dup_fd;
  d->objects[0].size = (size_t)size;
  d->objects[0].format_modifier = modifier;
  d->nb_layers = 1;
  d->layers[0].format = fourcc;
  d->layers[0].nb_planes = (int)nplanes;
  for (uint32_t p = 0; p < nplanes; p++) {
    d->layers[0].planes[p].object_index = 0;
    d->layers[0].planes[p].offset = (ptrdiff_t)offsets[p];
    d->layers[0].planes[p].pitch = (ptrdiff_t)pitches[p];
  }

  in->format = AV_PIX_FMT_DRM_PRIME;
  in->width = e->src_w;
  in->height = e->src_h;
  in->data[0] = (uint8_t *)d;
  in->buf[0] =
      av_buffer_create((uint8_t *)d, sizeof *d, free_drm_desc, NULL, 0);
  in->hw_frames_ctx = av_buffer_ref(e->drm_frames);
  in->pts = next_monotonic_pts(e, pts_us);
  if (!in->buf[0] || !in->hw_frames_ctx) {
    av_frame_free(&in);
    set_err(err, err_cap, "wrapping DRM frame buffer", 0);
    return -1;
  }

  int r = av_buffersrc_add_frame_flags(e->fsrc, in, AV_BUFFERSRC_FLAG_KEEP_REF);
  av_frame_free(&in);
  if (r < 0) {
    set_err(err, err_cap, "importing dmabuf into VAAPI filter graph", r);
    return -1;
  }

  for (;;) {
    r = av_buffersink_get_frame(e->fsink, e->filtered);
    if (r == AVERROR(EAGAIN) || r == AVERROR_EOF)
      break;
    if (r < 0) {
      set_err(err, err_cap, "filtering VAAPI frame", r);
      return -1;
    }
    e->filtered->pict_type =
        force_idr ? AV_PICTURE_TYPE_I : AV_PICTURE_TYPE_NONE;
    force_idr = 0;
    r = avcodec_send_frame(e->enc, e->filtered);
    av_frame_unref(e->filtered);
    if (r < 0) {
      set_err(err, err_cap, "sending frame to h264_vaapi", r);
      return -1;
    }
    if (drain_packets(e, cb, user, err, err_cap) < 0)
      return -1;
  }
  return 0;
}

struct JffStreamEnc *jff_stream_enc_open_x264(int src_w, int src_h, int out_w,
                                              int out_h, int fps,
                                              int bitrate_kbps, int qp,
                                              char *err, size_t err_cap) {
  av_log_set_level(AV_LOG_ERROR);

  const AVCodec *codec = avcodec_find_encoder_by_name("libx264");
  const char *name = "libx264";
  if (!codec) {
    codec = avcodec_find_encoder_by_name("libopenh264");
    name = "libopenh264";
  }
  if (!codec) {
    set_err(err, err_cap, "neither libx264 nor libopenh264 is available", 0);
    return NULL;
  }

  struct JffStreamEnc *e = calloc(1, sizeof *e);
  if (!e) {
    set_err(err, err_cap, "out of memory", 0);
    return NULL;
  }
  e->is_vaapi = 0;
  e->src_w = src_w;
  e->src_h = src_h;
  e->out_w = out_w;
  e->out_h = out_h;
  e->pkt = av_packet_alloc();
  e->yuv = av_frame_alloc();
  e->enc = avcodec_alloc_context3(codec);
  if (!e->pkt || !e->yuv || !e->enc) {
    set_err(err, err_cap, "out of memory", 0);
    jff_stream_enc_close(e);
    return NULL;
  }

  int fps_hint = fps > 0 ? fps : 60;
  e->fps_hint = fps_hint;
  e->enc->width = out_w;
  e->enc->height = out_h;
  e->enc->pix_fmt = AV_PIX_FMT_YUV420P;
  e->enc->time_base = (AVRational){1, 1000000};
  e->enc->framerate = (AVRational){fps_hint, 1};
  e->enc->sample_aspect_ratio = (AVRational){1, 1};
  e->enc->gop_size = fps_hint * GOP_SECONDS;
  e->enc->max_b_frames = 0;
  e->enc->colorspace = AVCOL_SPC_BT709;
  e->enc->color_primaries = AVCOL_PRI_BT709;
  e->enc->color_trc = AVCOL_TRC_BT709;
  e->enc->color_range = AVCOL_RANGE_MPEG;

  if (strcmp(name, "libx264") == 0) {
    (void)av_opt_set(e->enc->priv_data, "preset", "ultrafast", 0);
    (void)av_opt_set(e->enc->priv_data, "tune", "zerolatency", 0);
    (void)av_opt_set(e->enc->priv_data, "profile", "main", 0);
    (void)av_opt_set(e->enc->priv_data, "x264-params",
                     "repeat-headers=1:annexb=1:bframes=0:scenecut=0", 0);
  }
  if (bitrate_kbps > 0) {
    int64_t bps = (int64_t)bitrate_kbps * 1000;
    e->enc->bit_rate = bps;
    e->enc->rc_max_rate = (bps * 6) / 5;
    e->enc->rc_buffer_size = vbv_bits(bps, fps_hint);
  } else if (strcmp(name, "libx264") == 0) {
    (void)av_opt_set_int(e->enc->priv_data, "crf", qp > 0 ? qp : 22, 0);
  }

  int r = avcodec_open2(e->enc, codec, NULL);
  if (r < 0) {
    set_err(err, err_cap, "opening software H.264 encoder", r);
    jff_stream_enc_close(e);
    return NULL;
  }

  e->yuv->format = AV_PIX_FMT_YUV420P;
  e->yuv->width = out_w;
  e->yuv->height = out_h;
  e->yuv->colorspace = AVCOL_SPC_BT709;
  e->yuv->color_range = AVCOL_RANGE_MPEG;
  if ((r = av_frame_get_buffer(e->yuv, 32)) < 0) {
    set_err(err, err_cap, "allocating YUV frame", r);
    jff_stream_enc_close(e);
    return NULL;
  }

  e->sws =
      sws_getContext(src_w, src_h, AV_PIX_FMT_RGBA, out_w, out_h,
                     AV_PIX_FMT_YUV420P, SWS_FAST_BILINEAR, NULL, NULL, NULL);
  if (!e->sws) {
    set_err(err, err_cap, "creating RGBA->YUV420P converter", 0);
    jff_stream_enc_close(e);
    return NULL;
  }
  const int *coeffs = sws_getCoefficients(SWS_CS_ITU709);
  sws_setColorspaceDetails(e->sws, coeffs, 1, coeffs, 0, 0, 1 << 16, 1 << 16);
  snprintf(e->codec_name, sizeof e->codec_name, "%s", name);

  return e;
}

int jff_stream_enc_push_rgba(struct JffStreamEnc *e, const uint8_t *rgba,
                             int stride, int64_t pts_us, int force_idr,
                             JffPacketCb cb, void *user, char *err,
                             size_t err_cap) {
  if (!e || e->is_vaapi) {
    set_err(err, err_cap, "not a software encoder", 0);
    return -1;
  }
  int r = av_frame_make_writable(e->yuv);
  if (r < 0) {
    set_err(err, err_cap, "making YUV frame writable", r);
    return -1;
  }
  const uint8_t *src_slices[1] = {rgba};
  int src_strides[1] = {stride};
  sws_scale(e->sws, src_slices, src_strides, 0, e->src_h, e->yuv->data,
            e->yuv->linesize);

  e->yuv->pts = next_monotonic_pts(e, pts_us);
  e->yuv->pict_type = force_idr ? AV_PICTURE_TYPE_I : AV_PICTURE_TYPE_NONE;
  r = avcodec_send_frame(e->enc, e->yuv);
  if (r < 0) {
    set_err(err, err_cap, "sending frame to libx264", r);
    return -1;
  }
  return drain_packets(e, cb, user, err, err_cap);
}

/* Encode at another bitrate from the next frame on. libx264 takes it as it runs. h264_vaapi reads
 * it only when it is opened, so a second one takes over, which starts with a keyframe. On an error
 * the stream goes on as it was. */
int jff_stream_enc_set_bitrate(struct JffStreamEnc *e, int bitrate_kbps,
                               char *err, size_t err_cap) {
  if (!e || !e->enc || bitrate_kbps <= 0 || e->enc->bit_rate <= 0) {
    set_err(err, err_cap, "the stream has no bitrate to change", 0);
    return -1;
  }
  if (!e->is_vaapi) {
    if (strcmp(e->codec_name, "libx264") != 0) {
      set_err(err, err_cap, "this encoder cannot change its bitrate", 0);
      return -1;
    }
    int64_t bps = (int64_t)bitrate_kbps * 1000;
    e->enc->bit_rate = bps;
    e->enc->rc_max_rate = (bps * 6) / 5;
    e->enc->rc_buffer_size = vbv_bits(bps, e->fps_hint);
    return 0;
  }
  AVBufferRef *hwframes = av_buffersink_get_hw_frames_ctx(e->fsink);
  if (!hwframes) {
    set_err(err, err_cap, "VAAPI filter graph has no hwframes", 0);
    return -1;
  }
  AVCodecContext *old = e->enc;
  if (try_open_vaapi(e, old->codec, hwframes, e->fps_hint, bitrate_kbps, 0,
                     e->va_rc_mode, e->va_profile, e->va_low_power, err,
                     err_cap) < 0)
    return -1;
  avcodec_free_context(&old);
  return 0;
}
