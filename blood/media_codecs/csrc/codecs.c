#include <stdint.h>
#include <stddef.h>
#include <stdlib.h>
#include <string.h>
#include <opus/opus.h>
#include <vpx/vpx_decoder.h>
#include <vpx/vp8dx.h>
#include <dav1d/dav1d.h>

/* ---------------- Opus ---------------- */

uint64_t zcod_opus_create(int32_t rate, int32_t channels) {
    int err = 0;
    OpusDecoder *dec = opus_decoder_create(rate, channels, &err);
    if (!dec || err != OPUS_OK) {
        if (dec) opus_decoder_destroy(dec);
        return 0;
    }
    return (uint64_t)(uintptr_t)dec;
}

void zcod_opus_destroy(uint64_t handle) {
    if (handle) opus_decoder_destroy((OpusDecoder *)(uintptr_t)handle);
}

int32_t zcod_opus_reset(uint64_t handle) {
    if (!handle) return -1;
    return opus_decoder_ctl((OpusDecoder *)(uintptr_t)handle, OPUS_RESET_STATE);
}

int32_t zcod_opus_decode(
    uint64_t handle,
    const uint8_t *pkt, uint64_t pkt_len,
    int16_t *pcm, uint64_t pcm_len,
    int32_t frame_size
) {
    if (!handle || !pcm) return -1;
    (void)pcm_len;
    static const uint8_t empty_byte = 0;
    const unsigned char *in = (pkt && pkt_len > 0) ? (const unsigned char *)pkt : &empty_byte;
    return opus_decode((OpusDecoder *)(uintptr_t)handle, in, (opus_int32)pkt_len, pcm, frame_size, 0);
}

/* ---------------- VP9 (libvpx) ---------------- */

typedef struct {
    vpx_codec_ctx_t ctx;
    int live;
} ZcodVp9;

uint64_t zcod_vp9_open(uint32_t width, uint32_t height, uint32_t threads) {
    ZcodVp9 *vp9 = (ZcodVp9 *)calloc(1, sizeof(ZcodVp9));
    if (!vp9) return 0;
    vpx_codec_dec_cfg_t cfg;
    memset(&cfg, 0, sizeof(cfg));
    cfg.threads = threads ? threads : 1;
    cfg.w = width;
    cfg.h = height;
    if (vpx_codec_dec_init(&vp9->ctx, vpx_codec_vp9_dx(), &cfg, 0) != VPX_CODEC_OK) {
        free(vp9);
        return 0;
    }
    vpx_codec_control_(&vp9->ctx, VP9D_SET_ROW_MT, 1);
    vp9->live = 1;
    return (uint64_t)(uintptr_t)vp9;
}

void zcod_vp9_close(uint64_t handle) {
    if (!handle) return;
    ZcodVp9 *vp9 = (ZcodVp9 *)(uintptr_t)handle;
    if (vp9->live) vpx_codec_destroy(&vp9->ctx);
    free(vp9);
}

/* Returns: >0 decoded I420 bytes written into dst (dims in out_dims[0..2]), 0 no frame, <0 error. */
int32_t zcod_vp9_decode_i420(
    uint64_t handle,
    const uint8_t *pkt, uint64_t pkt_len,
    uint8_t *dst, uint64_t dst_len,
    uint32_t *out_dims, uint64_t dims_len
) {
    if (!handle || !out_dims || dims_len < 2) return -1;
    ZcodVp9 *vp9 = (ZcodVp9 *)(uintptr_t)handle;
    if (pkt && pkt_len > 0) {
        if (vpx_codec_decode(&vp9->ctx, pkt, (unsigned int)pkt_len, NULL, 0) != VPX_CODEC_OK) {
            return -2;
        }
    }
    vpx_codec_iter_t iter = NULL;
    vpx_image_t *img = vpx_codec_get_frame(&vp9->ctx, &iter);
    if (!img) return 0;
    if (img->fmt != VPX_IMG_FMT_I420) return -3;
    uint32_t w = img->d_w;
    uint32_t h = img->d_h;
    uint32_t cw = (w + 1u) / 2u;
    uint32_t ch = (h + 1u) / 2u;
    uint64_t need = (uint64_t)w * h + 2ull * cw * ch;
    out_dims[0] = w;
    out_dims[1] = h;
    if (!dst || dst_len < need) return -4;
    uint8_t *p = dst;
    for (uint32_t y = 0; y < h; y++) {
        memcpy(p, img->planes[VPX_PLANE_Y] + (size_t)y * (size_t)img->stride[VPX_PLANE_Y], w);
        p += w;
    }
    for (uint32_t y = 0; y < ch; y++) {
        memcpy(p, img->planes[VPX_PLANE_U] + (size_t)y * (size_t)img->stride[VPX_PLANE_U], cw);
        p += cw;
    }
    for (uint32_t y = 0; y < ch; y++) {
        memcpy(p, img->planes[VPX_PLANE_V] + (size_t)y * (size_t)img->stride[VPX_PLANE_V], cw);
        p += cw;
    }
    return (int32_t)need;
}

/* ---------------- AV1 (libdav1d) ---------------- */

uint64_t zcod_av1_open(uint32_t threads) {
    Dav1dSettings s;
    dav1d_default_settings(&s);
    s.n_threads = threads ? (int)threads : 4;
    s.max_frame_delay = 1;
    Dav1dContext *ctx = NULL;
    if (dav1d_open(&ctx, &s) < 0 || !ctx) {
        return 0;
    }
    return (uint64_t)(uintptr_t)ctx;
}

void zcod_av1_close(uint64_t handle) {
    if (!handle) return;
    Dav1dContext *ctx = (Dav1dContext *)(uintptr_t)handle;
    dav1d_close(&ctx);
}

void zcod_av1_flush(uint64_t handle) {
    if (!handle) return;
    dav1d_flush((Dav1dContext *)(uintptr_t)handle);
}

/* Sends one AV1 OBU packet (copies into dav1d-owned buffer) and attempts to pull an NV12 picture.
 * Returns >0 bytes written to dst, 0 if EAGAIN/no frame yet, <0 on error. */
int32_t zcod_av1_decode_nv12(
    uint64_t handle,
    const uint8_t *pkt, uint64_t pkt_len,
    uint8_t *dst, uint64_t dst_len,
    uint32_t *out_dims, uint64_t dims_len
) {
    if (!handle || !out_dims || dims_len < 2) return -1;
    Dav1dContext *ctx = (Dav1dContext *)(uintptr_t)handle;
    if (pkt && pkt_len > 0) {
        Dav1dData data;
        uint8_t *buf = dav1d_data_create(&data, (size_t)pkt_len);
        if (!buf) return -2;
        memcpy(buf, pkt, (size_t)pkt_len);
        int rc = dav1d_send_data(ctx, &data);
        if (rc < 0 && rc != DAV1D_ERR(EAGAIN)) {
            dav1d_data_unref(&data);
            return rc;
        }
    }
    Dav1dPicture pic;
    memset(&pic, 0, sizeof(pic));
    int prc = dav1d_get_picture(ctx, &pic);
    if (prc == DAV1D_ERR(EAGAIN)) return 0;
    if (prc < 0) return prc;
    uint32_t w = (uint32_t)pic.p.w;
    uint32_t h = (uint32_t)pic.p.h;
    uint32_t cw = (w + 1u) / 2u;
    uint32_t ch = (h + 1u) / 2u;
    uint64_t need = (uint64_t)w * h + 2ull * cw * ch;
    out_dims[0] = w;
    out_dims[1] = h;
    if (!dst || dst_len < need || pic.p.bpc != 8) {
        dav1d_picture_unref(&pic);
        return -4;
    }
    const uint8_t *y_src = (const uint8_t *)pic.data[0];
    const uint8_t *u_src = (const uint8_t *)pic.data[1];
    const uint8_t *v_src = (const uint8_t *)pic.data[2];
    ptrdiff_t y_stride = pic.stride[0];
    ptrdiff_t uv_stride = pic.stride[1];
    uint8_t *p = dst;
    for (uint32_t y = 0; y < h; y++) {
        memcpy(p, y_src + (ptrdiff_t)y * y_stride, w);
        p += w;
    }
    for (uint32_t y = 0; y < ch; y++) {
        const uint8_t *ur = u_src + (ptrdiff_t)y * uv_stride;
        const uint8_t *vr = v_src + (ptrdiff_t)y * uv_stride;
        for (uint32_t x = 0; x < cw; x++) {
            *p++ = ur[x];
            *p++ = vr[x];
        }
    }
    dav1d_picture_unref(&pic);
    return (int32_t)need;
}
