/*
 * Plain functions over libvpx, so the Rust side needs no libvpx struct
 * layouts: a VP8 encoder for I420 pictures, and a VP8/VP9 decoder.
 *
 * Copyright the moqqy authors. Licensed under MIT OR Apache-2.0.
 */

#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "vpx/vp8cx.h"
#include "vpx/vp8dx.h"
#include "vpx/vpx_decoder.h"
#include "vpx/vpx_encoder.h"

typedef struct {
  vpx_codec_ctx_t codec;
  vpx_codec_enc_cfg_t cfg;
  vpx_image_t image;
  vpx_codec_iter_t iter;
  int open;
} mq_enc;

typedef struct {
  vpx_codec_ctx_t codec;
  vpx_codec_iter_t iter;
  int open;
} mq_dec;

static void set_error(char *err, size_t len, const char *what, vpx_codec_ctx_t *ctx) {
  if (!err || len == 0) return;
  const char *detail = ctx ? vpx_codec_error(ctx) : "";
  snprintf(err, len, "%s: %s", what, detail ? detail : "");
}

/* A realtime VP8 encoder. bitrate is in kbit/s. */
void *mq_vp8_enc_new(int width, int height, int fps, int bitrate, int threads, int key_interval,
                     char *err, size_t err_len) {
  mq_enc *e = calloc(1, sizeof(mq_enc));
  if (!e) return NULL;
  vpx_codec_iface_t *iface = vpx_codec_vp8_cx();
  if (vpx_codec_enc_config_default(iface, &e->cfg, 0) != VPX_CODEC_OK) {
    set_error(err, err_len, "no default VP8 config", NULL);
    free(e);
    return NULL;
  }
  e->cfg.g_w = (unsigned)width;
  e->cfg.g_h = (unsigned)height;
  e->cfg.g_timebase.num = 1;
  e->cfg.g_timebase.den = 1000000; /* microseconds */
  e->cfg.rc_target_bitrate = (unsigned)bitrate;
  e->cfg.rc_end_usage = VPX_CBR;
  e->cfg.rc_min_quantizer = 4;
  e->cfg.rc_max_quantizer = 56;
  e->cfg.rc_undershoot_pct = 50;
  e->cfg.rc_overshoot_pct = 50;
  e->cfg.rc_buf_initial_sz = 500;
  e->cfg.rc_buf_optimal_sz = 600;
  e->cfg.rc_buf_sz = 1000;
  e->cfg.rc_dropframe_thresh = 0;
  e->cfg.g_lag_in_frames = 0;
  e->cfg.g_error_resilient = VPX_ERROR_RESILIENT_DEFAULT;
  e->cfg.g_threads = (unsigned)(threads > 0 ? threads : 1);
  e->cfg.g_pass = VPX_RC_ONE_PASS;
  e->cfg.kf_mode = VPX_KF_AUTO;
  e->cfg.kf_min_dist = 0;
  e->cfg.kf_max_dist = (unsigned)(key_interval > 0 ? key_interval : fps * 2);
  (void)fps;
  if (vpx_codec_enc_init(&e->codec, iface, &e->cfg, 0) != VPX_CODEC_OK) {
    set_error(err, err_len, "VP8 encoder init", &e->codec);
    free(e);
    return NULL;
  }
  e->open = 1;
  vpx_codec_control(&e->codec, VP8E_SET_CPUUSED, -8);
  vpx_codec_control(&e->codec, VP8E_SET_NOISE_SENSITIVITY, 0);
  vpx_codec_control(&e->codec, VP8E_SET_STATIC_THRESHOLD, 1);
  vpx_codec_control(&e->codec, VP8E_SET_TOKEN_PARTITIONS, 0);
  vpx_codec_control(&e->codec, VP8E_SET_MAX_INTRA_BITRATE_PCT, 300);
  return e;
}

/* Encodes one I420 picture. pts and duration in microseconds. 0 on success. */
int mq_vp8_enc_encode(void *p, const uint8_t *y, int y_stride, const uint8_t *u, int u_stride,
                      const uint8_t *v, int v_stride, int64_t pts, unsigned long duration,
                      int force_key, char *err, size_t err_len) {
  mq_enc *e = p;
  vpx_img_wrap(&e->image, VPX_IMG_FMT_I420, e->cfg.g_w, e->cfg.g_h, 1, (unsigned char *)y);
  e->image.planes[VPX_PLANE_Y] = (unsigned char *)y;
  e->image.planes[VPX_PLANE_U] = (unsigned char *)u;
  e->image.planes[VPX_PLANE_V] = (unsigned char *)v;
  e->image.stride[VPX_PLANE_Y] = y_stride;
  e->image.stride[VPX_PLANE_U] = u_stride;
  e->image.stride[VPX_PLANE_V] = v_stride;
  e->iter = NULL;
  vpx_codec_err_t r = vpx_codec_encode(&e->codec, &e->image, pts, duration,
                                       force_key ? VPX_EFLAG_FORCE_KF : 0, VPX_DL_REALTIME);
  if (r != VPX_CODEC_OK) {
    set_error(err, err_len, "VP8 encode", &e->codec);
    return -1;
  }
  return 0;
}

/* The next encoded frame from the last encode: 1 with data, 0 when done. */
int mq_vp8_enc_next(void *p, const uint8_t **data, size_t *len, int *key, int64_t *pts) {
  mq_enc *e = p;
  const vpx_codec_cx_pkt_t *pkt;
  while ((pkt = vpx_codec_get_cx_data(&e->codec, &e->iter)) != NULL) {
    if (pkt->kind != VPX_CODEC_CX_FRAME_PKT) continue;
    *data = pkt->data.frame.buf;
    *len = pkt->data.frame.sz;
    *key = (pkt->data.frame.flags & VPX_FRAME_IS_KEY) != 0;
    *pts = pkt->data.frame.pts;
    return 1;
  }
  return 0;
}

int mq_vp8_enc_set_bitrate(void *p, int bitrate) {
  mq_enc *e = p;
  e->cfg.rc_target_bitrate = (unsigned)bitrate;
  return vpx_codec_enc_config_set(&e->codec, &e->cfg) == VPX_CODEC_OK ? 0 : -1;
}

void mq_vp8_enc_free(void *p) {
  mq_enc *e = p;
  if (!e) return;
  if (e->open) vpx_codec_destroy(&e->codec);
  free(e);
}

/* A decoder: vp9 = 0 for VP8, 1 for VP9. */
void *mq_vpx_dec_new(int vp9, int threads, char *err, size_t err_len) {
  mq_dec *d = calloc(1, sizeof(mq_dec));
  if (!d) return NULL;
  vpx_codec_dec_cfg_t cfg;
  memset(&cfg, 0, sizeof(cfg));
  cfg.threads = (unsigned)(threads > 0 ? threads : 1);
  vpx_codec_iface_t *iface = vp9 ? vpx_codec_vp9_dx() : vpx_codec_vp8_dx();
  if (vpx_codec_dec_init(&d->codec, iface, &cfg, 0) != VPX_CODEC_OK) {
    set_error(err, err_len, "decoder init", &d->codec);
    free(d);
    return NULL;
  }
  d->open = 1;
  return d;
}

int mq_vpx_dec_decode(void *p, const uint8_t *data, size_t len, char *err, size_t err_len) {
  mq_dec *d = p;
  d->iter = NULL;
  if (vpx_codec_decode(&d->codec, data, (unsigned)len, NULL, 0) != VPX_CODEC_OK) {
    set_error(err, err_len, "decode", &d->codec);
    return -1;
  }
  return 0;
}

/*
 * The next decoded picture: 1 with its planes (8-bit I420 only), 0 when
 * there are no more, -1 for a format this shim does not hand out.
 */
int mq_vpx_dec_next(void *p, int *width, int *height, const uint8_t **planes, int *strides) {
  mq_dec *d = p;
  vpx_image_t *img = vpx_codec_get_frame(&d->codec, &d->iter);
  if (!img) return 0;
  if (img->fmt != VPX_IMG_FMT_I420 && img->fmt != VPX_IMG_FMT_YV12) return -1;
  *width = (int)img->d_w;
  *height = (int)img->d_h;
  int swap = img->fmt == VPX_IMG_FMT_YV12;
  planes[0] = img->planes[VPX_PLANE_Y];
  planes[1] = img->planes[swap ? VPX_PLANE_V : VPX_PLANE_U];
  planes[2] = img->planes[swap ? VPX_PLANE_U : VPX_PLANE_V];
  strides[0] = img->stride[VPX_PLANE_Y];
  strides[1] = img->stride[swap ? VPX_PLANE_V : VPX_PLANE_U];
  strides[2] = img->stride[swap ? VPX_PLANE_U : VPX_PLANE_V];
  return 1;
}

void mq_vpx_dec_free(void *p) {
  mq_dec *d = p;
  if (!d) return;
  if (d->open) vpx_codec_destroy(&d->codec);
  free(d);
}
