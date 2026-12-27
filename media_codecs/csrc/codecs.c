// Opus sound through libopus and AV1 movies through libavcodec, on the graphics
// card where it can and with dav1d where it cannot.

#include <libavcodec/avcodec.h>
#include <libavutil/hwcontext.h>
#include <libavutil/imgutils.h>
#include <libavutil/opt.h>
#include <opus/opus.h>
#include <pthread.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <zstd.h>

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

// --- Zstd ---

enum { ZSTD_DDICT_SLOTS = 8 };

typedef struct {
    uint64_t addr;
    size_t size;
    uint64_t head;
    uint64_t tail;
    ZSTD_DDict *ddict;
} ZstdDictEntry;

typedef struct {
    ZSTD_DCtx *dctx;
    ZstdDictEntry dicts[ZSTD_DDICT_SLOTS];
    uint32_t next_evict;
} ZstdTls;

static pthread_key_t zstd_tls_key;
static pthread_once_t zstd_tls_once = PTHREAD_ONCE_INIT;

static void zstd_tls_destroy(void *ptr) {
    ZstdTls *tls = (ZstdTls *)ptr;
    if (tls == NULL) {
        return;
    }
    for (int i = 0; i < ZSTD_DDICT_SLOTS; i++) {
        if (tls->dicts[i].ddict != NULL) {
            ZSTD_freeDDict(tls->dicts[i].ddict);
        }
    }
    if (tls->dctx != NULL) {
        ZSTD_freeDCtx(tls->dctx);
    }
    free(tls);
}

static void zstd_tls_init_key(void) {
    pthread_key_create(&zstd_tls_key, zstd_tls_destroy);
}

static ZstdTls *zstd_tls_get(void) {
    pthread_once(&zstd_tls_once, zstd_tls_init_key);
    ZstdTls *tls = (ZstdTls *)pthread_getspecific(zstd_tls_key);
    if (tls != NULL) {
        return tls;
    }
    tls = (ZstdTls *)calloc(1, sizeof(ZstdTls));
    if (tls == NULL) {
        return NULL;
    }
    tls->dctx = ZSTD_createDCtx();
    if (tls->dctx == NULL) {
        free(tls);
        return NULL;
    }
    pthread_setspecific(zstd_tls_key, tls);
    return tls;
}

static const ZSTD_DDict *zstd_cached_ddict(ZstdTls *tls, uint64_t dict_addr, size_t dict_size) {
    const uint8_t *p = (const uint8_t *)(uintptr_t)dict_addr;
    uint64_t head = 0, tail = 0;
    if (dict_size >= 8) {
        memcpy(&head, p, 8);
        memcpy(&tail, p + dict_size - 8, 8);
    } else {
        memcpy(&head, p, dict_size);
    }
    for (int i = 0; i < ZSTD_DDICT_SLOTS; i++) {
        ZstdDictEntry *e = &tls->dicts[i];
        if (e->ddict != NULL && e->addr == dict_addr && e->size == dict_size &&
            e->head == head && e->tail == tail) {
            return e->ddict;
        }
    }
    ZSTD_DDict *created = ZSTD_createDDict(p, dict_size);
    if (created == NULL) {
        return NULL;
    }
    uint32_t slot = tls->next_evict % ZSTD_DDICT_SLOTS;
    tls->next_evict++;
    if (tls->dicts[slot].ddict != NULL) {
        ZSTD_freeDDict(tls->dicts[slot].ddict);
    }
    tls->dicts[slot] = (ZstdDictEntry){
        .addr = dict_addr,
        .size = dict_size,
        .head = head,
        .tail = tail,
        .ddict = created,
    };
    return created;
}

uint64_t zcod_zstd_decompress(uint64_t dst, uint64_t dst_cap, uint64_t src, uint64_t src_size,
                              uint64_t dict, uint64_t dict_size) {
    ZstdTls *tls = zstd_tls_get();
    if (tls == NULL) {
        return (uint64_t)(-(int64_t)64); // ZSTD_error_memory_allocation
    }
    void *dst_p = (void *)(uintptr_t)dst;
    const void *src_p = (const void *)(uintptr_t)src;
    if (dict != 0 && dict_size != 0) {
        const ZSTD_DDict *ddict = zstd_cached_ddict(tls, dict, (size_t)dict_size);
        if (ddict != NULL) {
            return (uint64_t)ZSTD_decompress_usingDDict(
                tls->dctx, dst_p, (size_t)dst_cap, src_p, (size_t)src_size, ddict);
        }
        return (uint64_t)ZSTD_decompress_usingDict(
            tls->dctx, dst_p, (size_t)dst_cap, src_p, (size_t)src_size,
            (const void *)(uintptr_t)dict, (size_t)dict_size);
    }
    return (uint64_t)ZSTD_decompressDCtx(
        tls->dctx, dst_p, (size_t)dst_cap, src_p, (size_t)src_size);
}

// --- Zstd streaming (for game's chunked ZstdDecompressor at 0x70000f5c80) ---

enum { ZSTD_STREAM_SLOTS = 64 };

typedef struct {
    uint64_t key;
    ZSTD_DStream *dstream;
    int in_use;
    int done;
    uint64_t last_use;
} ZstdStreamSlot;

static pthread_mutex_t zstd_streams_mu = PTHREAD_MUTEX_INITIALIZER;
static ZstdStreamSlot zstd_streams[ZSTD_STREAM_SLOTS];
static uint64_t zstd_stream_clock = 0;

static int zstd_stream_checkout(uint64_t key, int is_init, ZSTD_DStream **out_ds) {
    pthread_mutex_lock(&zstd_streams_mu);
    zstd_stream_clock++;
    int found = -1;
    int free_slot = -1;
    int evict_slot = -1;
    uint64_t evict_age = UINT64_MAX;
    for (int i = 0; i < ZSTD_STREAM_SLOTS; i++) {
        if (zstd_streams[i].key == key && zstd_streams[i].dstream != NULL) {
            found = i;
            break;
        }
        if (zstd_streams[i].dstream == NULL && free_slot < 0) {
            free_slot = i;
        } else if (!zstd_streams[i].in_use && zstd_streams[i].done && zstd_streams[i].last_use < evict_age) {
            evict_age = zstd_streams[i].last_use;
            evict_slot = i;
        }
    }
    if (found < 0) {
        if (!is_init) {
            pthread_mutex_unlock(&zstd_streams_mu);
            return -1;
        }
        int slot = free_slot >= 0 ? free_slot : evict_slot;
        if (slot < 0) {
            // Fall back to evicting oldest idle slot.
            for (int i = 0; i < ZSTD_STREAM_SLOTS; i++) {
                if (!zstd_streams[i].in_use && zstd_streams[i].last_use < evict_age) {
                    evict_age = zstd_streams[i].last_use;
                    slot = i;
                }
            }
        }
        if (slot < 0) {
            pthread_mutex_unlock(&zstd_streams_mu);
            return -1;
        }
        if (zstd_streams[slot].dstream == NULL) {
            zstd_streams[slot].dstream = ZSTD_createDStream();
            if (zstd_streams[slot].dstream == NULL) {
                pthread_mutex_unlock(&zstd_streams_mu);
                return -1;
            }
        }
        zstd_streams[slot].key = key;
        found = slot;
    }
    zstd_streams[found].in_use = 1;
    zstd_streams[found].done = 0;
    zstd_streams[found].last_use = zstd_stream_clock;
    *out_ds = zstd_streams[found].dstream;
    pthread_mutex_unlock(&zstd_streams_mu);
    return found;
}

static void zstd_stream_checkin(int slot, int done) {
    pthread_mutex_lock(&zstd_streams_mu);
    zstd_streams[slot].in_use = 0;
    zstd_streams[slot].done = done;
    pthread_mutex_unlock(&zstd_streams_mu);
}

// `out_info`: [0] = written_bytes, [1] = content_size (on init), [2] = status (0=more, 1=done, 2=err_dst_small, 3=err_other)
void zcod_zstd_stream_chunk(uint64_t key, int32_t is_init, uint64_t dst, uint64_t dst_cap,
                            uint64_t src, uint64_t src_size, uint64_t dict, uint64_t dict_size,
                            uint64_t *out_info, size_t out_len) {
    if (out_len < 3) {
        return;
    }
    out_info[0] = 0;
    out_info[1] = 0;
    out_info[2] = 3;

    ZSTD_DStream *ds = NULL;
    int slot = zstd_stream_checkout(key, is_init, &ds);
    if (slot < 0) {
        return;
    }

    const void *src_p = (const void *)(uintptr_t)src;
    if (is_init) {
        unsigned long long csize = ZSTD_getFrameContentSize(src_p, (size_t)src_size);
        if (csize == ZSTD_CONTENTSIZE_UNKNOWN || csize == ZSTD_CONTENTSIZE_ERROR) {
            zstd_stream_checkin(slot, 1);
            return;
        }
        out_info[1] = (uint64_t)csize;
        ZSTD_DCtx_reset(ds, ZSTD_reset_session_only);
        if (dict != 0 && dict_size != 0) {
            // Load dictionary into this DStream (may migrate across threads, so load into DStream directly).
            size_t lr = ZSTD_DCtx_loadDictionary(ds, (const void *)(uintptr_t)dict, (size_t)dict_size);
            if (ZSTD_isError(lr)) {
                zstd_stream_checkin(slot, 1);
                return;
            }
        } else {
            ZSTD_DCtx_refDDict(ds, NULL);
        }
    }

    ZSTD_inBuffer input = { src_p, (size_t)src_size, 0 };
    ZSTD_outBuffer output = { (void *)(uintptr_t)dst, (size_t)dst_cap, 0 };
    int done = 0;
    uint64_t status = 0;

    while (input.pos < input.size) {
        size_t before_in = input.pos;
        size_t before_out = output.pos;
        size_t ret = ZSTD_decompressStream(ds, &output, &input);
        if (ZSTD_isError(ret)) {
            status = (ret == (size_t)(-(int64_t)70)) ? 2 : 3;
            done = 1;
            break;
        }
        if (ret == 0) {
            status = 1;
            done = 1;
            break;
        }
        if (input.pos == before_in && output.pos == before_out) {
            // Destination buffer full before frame completed.
            status = 2;
            done = 1;
            break;
        }
    }

    out_info[0] = (uint64_t)output.pos;
    out_info[2] = status;
    zstd_stream_checkin(slot, done);
}
