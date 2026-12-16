/*
 * Native FFmpeg low-latency H.264 decoder for jff phone-cast.
 *
 * One access unit in, zero or one picture out. The picture is converted to BGRA
 * (the byte order of WL_SHM_FORMAT_XRGB8888 on little endian) straight into
 * memory the caller hands out through `acquire`, so no copy sits between the
 * decoder and the shm buffer.
 *
 * Low delay on purpose: one thread (frame threading holds frames back), no
 * reordering, fast decoding flags. The phone's encoder makes no B-frames.
 */

#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include <libavcodec/avcodec.h>
#include <libavutil/avutil.h>
#include <libavutil/opt.h>
#include <libavutil/pixfmt.h>
#include <libswscale/swscale.h>

/* Memory for one BGRA picture of w x h, `*stride` bytes per row, or NULL to
 * skip the picture (no free buffer). Valid until `present` or the next
 * `acquire`. */
typedef uint8_t *(*JffCastAcquire)(void *user, int w, int h, int *stride);
/* The picture handed out by the last `acquire` is complete. */
typedef void (*JffCastPresent)(void *user, int64_t pts_us);

struct JffCastDec {
  AVCodecContext *ctx;
  AVPacket *pkt;
  AVFrame *frame;
  struct SwsContext *sws;
  char name[32];
};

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

const char *jff_cast_dec_name(const struct JffCastDec *d) {
  return d ? d->name : "";
}

void jff_cast_dec_close(struct JffCastDec *d) {
  if (!d)
    return;
  av_packet_free(&d->pkt);
  av_frame_free(&d->frame);
  if (d->sws)
    sws_freeContext(d->sws);
  avcodec_free_context(&d->ctx);
  free(d);
}

struct JffCastDec *jff_cast_dec_open(char *err, size_t cap) {
  const AVCodec *codec = avcodec_find_decoder(AV_CODEC_ID_H264);
  if (!codec) {
    set_err(err, cap, "this FFmpeg has no H.264 decoder", 0);
    return NULL;
  }
  struct JffCastDec *d = calloc(1, sizeof *d);
  if (!d) {
    set_err(err, cap, "out of memory", 0);
    return NULL;
  }
  d->ctx = avcodec_alloc_context3(codec);
  d->pkt = av_packet_alloc();
  d->frame = av_frame_alloc();
  if (!d->ctx || !d->pkt || !d->frame) {
    set_err(err, cap, "out of memory", 0);
    jff_cast_dec_close(d);
    return NULL;
  }
  d->ctx->flags |= AV_CODEC_FLAG_LOW_DELAY;
  d->ctx->flags2 |= AV_CODEC_FLAG2_FAST;
  d->ctx->thread_count = 1;
  d->ctx->has_b_frames = 0;
  int r = avcodec_open2(d->ctx, codec, NULL);
  if (r < 0) {
    set_err(err, cap, "cannot open the H.264 decoder", r);
    jff_cast_dec_close(d);
    return NULL;
  }
  snprintf(d->name, sizeof d->name, "%s (cpu)", codec->name);
  return d;
}

/* Forget everything before the next keyframe. */
void jff_cast_dec_flush(struct JffCastDec *d) {
  if (d && d->ctx)
    avcodec_flush_buffers(d->ctx);
}

/* Decode one access unit. Returns how many pictures came out (0 or 1 in
 * practice) or a negative error, after which the caller flushes and waits for a
 * keyframe. */
int jff_cast_dec_push(struct JffCastDec *d, const uint8_t *data, size_t len,
                      int64_t pts_us, JffCastAcquire acquire,
                      JffCastPresent present, void *user, char *err,
                      size_t cap) {
  int shown = 0;
  /* av_new_packet pads the copy, which the decoder's bit reader relies on. */
  int r = av_new_packet(d->pkt, (int)len);
  if (r < 0) {
    set_err(err, cap, "out of memory", r);
    return -1;
  }
  memcpy(d->pkt->data, data, len);
  d->pkt->pts = pts_us;
  r = avcodec_send_packet(d->ctx, d->pkt);
  av_packet_unref(d->pkt);
  if (r < 0 && r != AVERROR(EAGAIN)) {
    set_err(err, cap, "avcodec_send_packet", r);
    return -1;
  }
  for (;;) {
    r = avcodec_receive_frame(d->ctx, d->frame);
    if (r == AVERROR(EAGAIN) || r == AVERROR_EOF)
      break;
    if (r < 0) {
      set_err(err, cap, "avcodec_receive_frame", r);
      return -1;
    }
    int w = d->frame->width, h = d->frame->height;
    int stride = 0;
    uint8_t *dst = acquire(user, w, h, &stride);
    if (dst) {
      d->sws = sws_getCachedContext(
          d->sws, w, h, (enum AVPixelFormat)d->frame->format, w, h,
          AV_PIX_FMT_BGRA, SWS_FAST_BILINEAR, NULL, NULL, NULL);
      if (!d->sws) {
        av_frame_unref(d->frame);
        set_err(err, cap, "cannot make the colour converter", 0);
        return -1;
      }
      /* MediaCodec does not always say which matrix it used: BT.709 for HD,
       * BT.601 below. */
      int cs = SWS_CS_ITU709;
      switch (d->frame->colorspace) {
      case AVCOL_SPC_BT470BG:
      case AVCOL_SPC_SMPTE170M:
        cs = SWS_CS_ITU601;
        break;
      case AVCOL_SPC_BT2020_NCL:
      case AVCOL_SPC_BT2020_CL:
        cs = SWS_CS_BT2020;
        break;
      case AVCOL_SPC_BT709:
        break;
      default:
        cs = h >= 720 ? SWS_CS_ITU709 : SWS_CS_ITU601;
      }
      int src_full = d->frame->color_range == AVCOL_RANGE_JPEG;
      sws_setColorspaceDetails(d->sws, sws_getCoefficients(cs), src_full,
                               sws_getCoefficients(SWS_CS_DEFAULT), 1, 0,
                               1 << 16, 1 << 16);
      uint8_t *planes[4] = {dst, NULL, NULL, NULL};
      int strides[4] = {stride, 0, 0, 0};
      sws_scale(d->sws, (const uint8_t *const *)d->frame->data,
                d->frame->linesize, 0, h, planes, strides);
      int64_t out_pts =
          d->frame->pts != AV_NOPTS_VALUE ? d->frame->pts : pts_us;
      present(user, out_pts);
      shown++;
    }
    av_frame_unref(d->frame);
  }
  return shown;
}
