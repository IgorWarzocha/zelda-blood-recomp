// AMD's FSR 4.1.2 through the Linux bridge around its Windows libraries.
// One context at a time, used from the thread that opened it.
//
// FFI struct and API declarations are adapted from AMD FidelityFX SDK 2.4
// Vulkan headers (`ffx_api.h`, `ffx_api_vk.h`, `ffx_upscale.h`, MIT,
// Copyright (c) 2026 Advanced Micro Devices, Inc.) and DuIslingr's
// `ffx-vk-linux` bridge (`e1d5a415ed78dd5db7c6d00258d06acccb424307`, MIT,
// Copyright (c) 2026 DuIslingr). See `blood/fsr_sys/THIRD_PARTY_NOTICES.md`.

#include <dlfcn.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

typedef struct Header {
    uint64_t type;
    struct Header *next;
} Header;

typedef struct {
    uint32_t type, format, width, height, depth, levels, flags, usage;
} Description;

typedef struct {
    void *resource;
    Description description;
    uint32_t state;
} Resource;

typedef struct {
    uint32_t width, height;
} Size;

typedef struct {
    Header header;
    void *device, *physical, *proc_addr;
} Backend;

typedef struct {
    Header header;
    uint64_t create_type;
    void *device;
    uint64_t *count;
    uint64_t *ids;
    const char **names;
} Versions;

typedef struct {
    Header header;
    uint64_t id;
} Pin;

typedef struct {
    Header header;
    uint32_t version;
} ApiVersion;

typedef struct {
    Header header;
    uint32_t flags;
    Size render, output;
    void (*message)(uint32_t, const uint32_t *);
} Create;

typedef struct {
    Header header;
    void *command;
    Resource color, depth, motion, exposure, reactive, composition, output;
    float jitter[2];
    float motion_scale[2];
    Size render, upscale;
    bool sharpen;
    float sharpness, delta_ms, pre_exposure;
    bool reset;
    float near_plane, far_plane, fov_y, metres_per_unit;
    uint32_t flags;
} Dispatch;

_Static_assert(sizeof(Description) == 32, "Description");
_Static_assert(sizeof(Resource) == 48, "Resource");
_Static_assert(sizeof(Backend) == 40, "Backend");
_Static_assert(sizeof(Versions) == 56, "Versions");
_Static_assert(sizeof(Create) == 48, "Create");
_Static_assert(sizeof(Dispatch) == 432, "Dispatch");
_Static_assert(offsetof(Dispatch, flags) == 428, "Dispatch.flags");

enum {
    BACKEND = 0x1000003,
    UPSCALE = 0x10000,
    UPSCALE_DISPATCH = 0x10001,
    UPSCALE_VERSION = 0x1000b,
    GET_VERSIONS = 4,
    OVERRIDE_VERSION = 5,
    API_VERSION = 16781314,
    HDR_AND_AUTO_EXPOSURE = 1 | 32,
    TEXTURE_2D = 2,
    UNORDERED = 2,
    DEPTH = 4,
    STATE_UNORDERED = 2,
    STATE_COMPUTE_READ = 4,
    RGBA16F = 4,
    RG16F = 18,
    R32F = 28,
};
#define FSR_4_1_2 0xf5a5ca1e01001002ull

extern void *vkGetDeviceProcAddr(void *device, const char *name);

static void *library;
static uint32_t (*create)(void **, Header *, const void *);
static uint32_t (*destroy)(void **, const void *);
static uint32_t (*query)(void **, Header *);
static uint32_t (*dispatch)(void **, const Header *);
static char error[512];

static int wrong(const char *what, const char *why, uint32_t code) {
    snprintf(error, sizeof error, "%s: %s (%u)", what, why ? why : "no reason given", code);
    return -1;
}

static void message(uint32_t kind, const uint32_t *wide) {
    fprintf(stderr, "FSR says (%u): ", kind);
    for (; wide && *wide; wide++) {
        fputc(*wide < 128 ? (int)*wide : '?', stderr);
    }
    fputc('\n', stderr);
}

// The library and what it loaded stay for as long as the program runs.
static int load(const char *directory) {
    if (library) {
        return 0;
    }
    char path[1024];
    snprintf(path, sizeof path, "%s/libffx_vk_linux.so", directory);
    void *found = dlopen(path, RTLD_NOW | RTLD_LOCAL);
    if (!found) {
        return wrong("load", dlerror(), 0);
    }
    int (*start)(const char *) = dlsym(found, "ffxvkLoad");
    int (*model)(const char *) = dlsym(found, "ffxvkFsr4Model");
    const char *(*why)(void) = dlsym(found, "ffxvkError");
    create = dlsym(found, "ffxCreateContext");
    destroy = dlsym(found, "ffxDestroyContext");
    query = dlsym(found, "ffxQuery");
    dispatch = dlsym(found, "ffxDispatch");
    if (!start || !model || !why || !create || !destroy || !query || !dispatch) {
        return wrong("load", "functions are missing", 0);
    }
    int code = start(directory);
    if (code == 0) {
        code = model(NULL);
    }
    if (code != 0) {
        return wrong("load AMD's libraries", why(), (uint32_t)code);
    }
    library = found;
    return 0;
}

typedef struct {
    uint64_t device, physical;
    uint32_t width, height, output_width, output_height;
} ZfsrSetup;

uint64_t zfsr_open(const char *directory, const ZfsrSetup *s) {
    if (load(directory) != 0) {
        return 0;
    }
    Backend backend = {
        .header = {BACKEND, NULL},
        .device = (void *)s->device,
        .physical = (void *)s->physical,
        .proc_addr = (void *)vkGetDeviceProcAddr,
    };
    uint64_t count = 0, ids[64];
    Versions versions = {.header = {GET_VERSIONS, NULL}, .create_type = UPSCALE, .device = &backend.device, .count = &count};
    uint32_t code = query(NULL, &versions.header);
    if (code != 0 || count == 0 || count > 64) {
        wrong("list versions", "none", code);
        return 0;
    }
    versions.ids = ids;
    code = query(NULL, &versions.header);
    bool found = false;
    for (uint64_t i = 0; code == 0 && i < count; i++) {
        found |= ids[i] == FSR_4_1_2;
    }
    if (!found) {
        wrong("list versions", "4.1.2 is not there", code);
        return 0;
    }
    ApiVersion version = {{UPSCALE_VERSION, NULL}, API_VERSION};
    Pin pin = {{OVERRIDE_VERSION, &version.header}, FSR_4_1_2};
    backend.header.next = &pin.header;
    Create info = {
        .header = {UPSCALE, &backend.header},
        .flags = HDR_AND_AUTO_EXPOSURE,
        .render = {s->width, s->height},
        .output = {s->output_width, s->output_height},
        .message = message,
    };
    void *context = NULL;
    code = create(&context, &info.header, NULL);
    if (code != 0 || !context) {
        wrong("create", "refused", code);
        return 0;
    }
    return (uint64_t)context;
}

int32_t zfsr_close(uint64_t context) {
    void *c = (void *)context;
    uint32_t code = destroy(&c, NULL);
    return code == 0 ? 0 : wrong("close", "refused", code);
}

typedef struct {
    uint64_t command, color, depth, motion, output;
    uint32_t width, height, output_width, output_height;
    float jitter_x, jitter_y, sharpness, delta_ms, near_plane, far_plane, fov_y;
    uint32_t reset;
} ZfsrFrame;

static Resource picture(uint64_t image, uint32_t format, uint32_t width, uint32_t height, uint32_t usage, uint32_t state) {
    return (Resource){(void *)image, {TEXTURE_2D, format, width, height, 1, 1, 0, usage}, state};
}

// Record into a command buffer. Inputs are in the read-only layout and the
// output in the general one. After a failure the commands are worthless.
int32_t zfsr_record(uint64_t context, const ZfsrFrame *f) {
    Dispatch d = {
        .header = {UPSCALE_DISPATCH, NULL},
        .command = (void *)f->command,
        // Colour and motion were made by a compute shader, so both have UAV use.
        .color = picture(f->color, RGBA16F, f->width, f->height, UNORDERED, STATE_COMPUTE_READ),
        .depth = picture(f->depth, R32F, f->width, f->height, DEPTH, STATE_COMPUTE_READ),
        .motion = picture(f->motion, RG16F, f->width, f->height, UNORDERED, STATE_COMPUTE_READ),
        .output = picture(f->output, RGBA16F, f->output_width, f->output_height, UNORDERED, STATE_UNORDERED),
        .jitter = {f->jitter_x, f->jitter_y},
        .motion_scale = {1, 1},
        .render = {f->width, f->height},
        .upscale = {f->output_width, f->output_height},
        .sharpen = f->sharpness > 0,
        .sharpness = f->sharpness,
        .delta_ms = f->delta_ms,
        .pre_exposure = 1,
        .reset = f->reset != 0,
        .near_plane = f->near_plane,
        .far_plane = f->far_plane,
        .fov_y = f->fov_y,
        .metres_per_unit = 1,
    };
    void *c = (void *)context;
    uint32_t code = dispatch(&c, &d.header);
    return code == 0 ? 0 : wrong("record", "refused", code);
}

size_t zfsr_error(uint8_t *out, size_t size) {
    size_t n = strnlen(error, sizeof error);
    n = n < size ? n : size;
    memcpy(out, error, n);
    return n;
}
