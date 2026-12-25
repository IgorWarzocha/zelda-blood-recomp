// Opus sound through libopus and AV1 movies through libavcodec, on the graphics
// card where it can and with dav1d where it cannot.

#include <libavcodec/avcodec.h>
#include <libavutil/hwcontext.h>
#include <libavutil/imgutils.h>
#include <libavutil/opt.h>
#include <opus/opus.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

// --- Opus ---

uint64_t zcod_opus_open(int32_t rate, int32_t channels) {
    int error = 0;
    OpusDecoder *decoder = opus_decoder_create(rate, channels, &error);
    return error == OPUS_OK ? (uint64_t)(uintptr_t)decoder : 0;
}

void zcod_opus_close(uint64_t decoder) {
    opus_decoder_destroy((OpusDecoder *)(uintptr_t)decoder);
}

int32_t zcod_opus_reset(uint64_t decoder) {
    return opus_decoder_ctl((OpusDecoder *)(uintptr_t)decoder, OPUS_RESET_STATE);
}

int32_t zcod_opus_decode(uint64_t decoder, uint64_t packet, int32_t bytes, uint64_t samples, int32_t frames) {
    return opus_decode((OpusDecoder *)(uintptr_t)decoder, (const unsigned char *)(uintptr_t)packet, bytes,
                       (opus_int16 *)(uintptr_t)samples, frames, 0);
}

// --- Movies ---

typedef struct {
    AVCodecContext *context;
    AVPacket *packet;
    // Memory for pictures copied off the card, reused from one to the next.
    AVBufferPool *pool;
    int pool_bytes;
    int error;
} Movie;

static Movie *movie_of(uint64_t movie) {
    return (Movie *)(uintptr_t)movie;
}

static AVFrame *frame_of(uint64_t picture) {
    return (AVFrame *)(uintptr_t)picture;
}

void zcod_movie_close(uint64_t handle) {
    Movie *movie = movie_of(handle);
    avcodec_free_context(&movie->context);
    av_packet_free(&movie->packet);
    av_buffer_pool_uninit(&movie->pool);
    free(movie);
}

static enum AVPixelFormat on_card(AVCodecContext *context, const enum AVPixelFormat *formats) {
    (void)context;
    while (*formats != AV_PIX_FMT_NONE && *formats != AV_PIX_FMT_VULKAN) {
        formats++;
    }
    return *formats;
}

static uint64_t opened(AVCodecContext *context, const AVCodec *codec) {
    Movie *movie = calloc(1, sizeof(Movie));
    if (movie == NULL) {
        avcodec_free_context(&context);
        return 0;
    }
    movie->context = context;
    movie->packet = av_packet_alloc();
    if (movie->packet == NULL || avcodec_open2(context, codec, NULL) < 0) {
        zcod_movie_close((uint64_t)(uintptr_t)movie);
        return 0;
    }
    return (uint64_t)(uintptr_t)movie;
}

uint64_t zcod_movie_open_card(void) {
    const AVCodec *codec = avcodec_find_decoder_by_name("av1");
    AVCodecContext *context = codec != NULL ? avcodec_alloc_context3(codec) : NULL;
    if (context == NULL) {
        return 0;
    }
    if (av_hwdevice_ctx_create(&context->hw_device_ctx, AV_HWDEVICE_TYPE_VULKAN, "RADV", NULL, 0) < 0) {
        avcodec_free_context(&context);
        return 0;
    }
    context->get_format = on_card;
    context->thread_count = 1;
    return opened(context, codec);
}

uint64_t zcod_movie_open_threads(int32_t threads) {
    const AVCodec *codec = avcodec_find_decoder_by_name("libdav1d");
    AVCodecContext *context = codec != NULL ? avcodec_alloc_context3(codec) : NULL;
    if (context == NULL) {
        return 0;
    }
    context->thread_count = threads;
    av_opt_set_int(context->priv_data, "max_frame_delay", 2, 0);
    return opened(context, codec);
}

size_t zcod_movie_error(uint64_t handle, uint8_t *text, size_t room) {
    char message[AV_ERROR_MAX_STRING_SIZE];
    av_strerror(movie_of(handle)->error, message, sizeof(message));
    size_t length = strlen(message);
    length = length < room ? length : room;
    memcpy(text, message, length);
    return length;
}

// 1 when taken, 0 when a picture must be received first, -1 on an error.
static int32_t send(Movie *movie, const AVPacket *packet) {
    movie->error = avcodec_send_packet(movie->context, packet);
    return movie->error == AVERROR(EAGAIN) ? 0 : movie->error < 0 ? -1 : 1;
}

int32_t zcod_movie_send(uint64_t handle, const uint8_t *data, size_t bytes, int64_t time) {
    Movie *movie = movie_of(handle);
    movie->error = av_new_packet(movie->packet, (int)bytes);
    if (movie->error < 0) {
        return -1;
    }
    memcpy(movie->packet->data, data, bytes);
    movie->packet->pts = time;
    int32_t done = send(movie, movie->packet);
    av_packet_unref(movie->packet);
    return done;
}

int32_t zcod_movie_finish(uint64_t handle) {
    return send(movie_of(handle), NULL);
}

void zcod_movie_flush(uint64_t handle) {
    avcodec_flush_buffers(movie_of(handle)->context);
}

// The next picture, or 0 if there is none yet or an error came up.
uint64_t zcod_movie_receive(uint64_t handle) {
    Movie *movie = movie_of(handle);
    AVFrame *frame = av_frame_alloc();
    movie->error = frame == NULL ? AVERROR(ENOMEM) : avcodec_receive_frame(movie->context, frame);
    if (movie->error >= 0) {
        return (uint64_t)(uintptr_t)frame;
    }
    if (movie->error == AVERROR(EAGAIN) || movie->error == AVERROR_EOF) {
        movie->error = 0;
    }
    av_frame_free(&frame);
    return 0;
}

int32_t zcod_movie_failed(uint64_t handle) {
    return movie_of(handle)->error < 0;
}

void zcod_picture_close(uint64_t picture) {
    AVFrame *frame = frame_of(picture);
    av_frame_free(&frame);
}

// Bring a picture into memory the processor reads. Uses up `picture`; gives 0
// on an error.
uint64_t zcod_movie_fetch(uint64_t handle, uint64_t picture) {
    Movie *movie = movie_of(handle);
    AVFrame *from = frame_of(picture);
    if (from->format == AV_PIX_FMT_YUV420P || from->format == AV_PIX_FMT_NV12) {
        return picture;
    }
    AVFrame *to = av_frame_alloc();
    movie->error = to == NULL ? AVERROR(ENOMEM) : 0;
    if (movie->error == 0 && from->format != AV_PIX_FMT_VULKAN) {
        movie->error = AVERROR_PATCHWELCOME;
    }
    if (movie->error == 0) {
        to->format = AV_PIX_FMT_NV12;
        to->width = from->width;
        to->height = from->height;
        to->pts = from->pts;
        int bytes = av_image_get_buffer_size(AV_PIX_FMT_NV12, to->width, to->height, 64);
        if (bytes > 0 && bytes != movie->pool_bytes) {
            av_buffer_pool_uninit(&movie->pool);
            movie->pool = av_buffer_pool_init((size_t)bytes, NULL);
            movie->pool_bytes = bytes;
        }
        to->buf[0] = bytes > 0 && movie->pool != NULL ? av_buffer_pool_get(movie->pool) : NULL;
        movie->error = to->buf[0] == NULL
            ? AVERROR(ENOMEM)
            : av_image_fill_arrays(to->data, to->linesize, to->buf[0]->data, AV_PIX_FMT_NV12, to->width, to->height, 64);
    }
    if (movie->error >= 0) {
        movie->error = av_hwframe_transfer_data(to, from, 0);
    }
    av_frame_free(&from);
    if (movie->error < 0) {
        av_frame_free(&to);
    }
    return (uint64_t)(uintptr_t)to;
}

// Another handle to the same pixels.
uint64_t zcod_picture_share(uint64_t picture) {
    return (uint64_t)(uintptr_t)av_frame_clone(frame_of(picture));
}

// Width, height and time.
void zcod_picture_form(uint64_t picture, int64_t *form, size_t count) {
    const AVFrame *frame = frame_of(picture);
    const int64_t values[3] = {frame->width, frame->height, frame->pts};
    memcpy(form, values, (count < 3 ? count : 3) * sizeof(int64_t));
}

static uint64_t least(uint64_t a, uint64_t b) {
    return a < b ? a : b;
}

// Copy a part of a picture as NV12. `part` is x, y, width and height, then for
// brightness and for colour the address, bytes from row to row, and size.
void zcod_picture_copy(uint64_t picture, const uint64_t *part, size_t count) {
    if (count != 10) {
        return;
    }
    const AVFrame *frame = frame_of(picture);
    uint64_t width = (uint64_t)frame->width, height = (uint64_t)frame->height;
    uint64_t x = least(part[0], width), y = least(part[1], height);
    uint64_t columns = least(part[2], width - x), rows = least(part[3], height - y);
    for (int plane = 0; plane < 2; plane++) {
        uint8_t *to = (uint8_t *)(uintptr_t)part[4 + plane * 3];
        uint64_t pitch = part[5 + plane * 3], size = part[6 + plane * 3];
        uint64_t bytes = least(plane == 0 ? columns : (columns + 1) / 2 * 2, pitch);
        uint64_t lines = plane == 0 ? rows : (rows + 1) / 2;
        uint64_t top = plane == 0 ? y : y / 2, left = plane == 0 ? x : x / 2 * 2;
        if (to == NULL || bytes == 0) {
            continue;
        }
        for (uint64_t line = 0; line < lines && line * pitch + bytes <= size; line++) {
            uint8_t *row = to + line * pitch;
            int64_t at = (int64_t)(top + line);
            if (plane == 0 || frame->format == AV_PIX_FMT_NV12) {
                memcpy(row, frame->data[plane] + at * frame->linesize[plane] + left, bytes);
                continue;
            }
            const uint8_t *u = frame->data[1] + at * frame->linesize[1] + left / 2;
            const uint8_t *v = frame->data[2] + at * frame->linesize[2] + left / 2;
            for (uint64_t i = 0; i < bytes; i++) {
                row[i] = i % 2 == 0 ? u[i / 2] : v[i / 2];
            }
        }
    }
}
