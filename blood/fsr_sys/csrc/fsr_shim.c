#define _POSIX_C_SOURCE 200809L

#include <dlfcn.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/stat.h>

// --- FidelityFX SDK 2.4 / FSR 4.1.2 C ABI (matches `fsr/src/sdk/abi.rs`) ---

enum {
    FFX_API_RETURN_OK = 0,
    FFX_API_RETURN_ERROR = 1,
    FFX_API_RETURN_ERROR_UNKNOWN_DESCTYPE = 2,
    FFX_API_RETURN_ERROR_RUNTIME_ERROR = 3,
    FFX_API_RETURN_NO_PROVIDER = 4,
    FFX_API_RETURN_ERROR_MEMORY = 5,
    FFX_API_RETURN_ERROR_PARAMETER = 6,
    FFX_API_RETURN_PROVIDER_NO_SUPPORT_NEW_DESCTYPE = 7
};

enum {
    FFX_API_QUERY_DESC_TYPE_GET_VERSIONS = 4,
    FFX_API_DESC_TYPE_OVERRIDE_VERSION = 5,
    FFX_API_QUERY_DESC_TYPE_GET_PROVIDER_VERSION = 6
};

static const uint64_t FFX_DESC_BACKEND_VK = 16777219ULL;
static const uint64_t FFX_DESC_UPSCALE = 65536ULL;
static const uint64_t FFX_DESC_DISPATCH_UPSCALE = 65537ULL;
static const uint64_t FFX_DESC_QUERY_RENDER_RESOLUTION = 65539ULL;
static const uint64_t FFX_DESC_QUERY_JITTER_PHASE_COUNT = 65540ULL;
static const uint64_t FFX_DESC_QUERY_JITTER_OFFSET = 65541ULL;
static const uint64_t FFX_DESC_UPSCALE_VERSION = 65547ULL;
static const uint32_t FFX_UPSCALER_VERSION = 16781314u;
static const uint64_t FFX_PROVIDER_FSR412 = 0xf5a5ca1e01001002ULL;

enum {
    FFX_API_RESOURCE_TYPE_TEXTURE2D = 2,
    FFX_API_RESOURCE_FLAGS_NONE = 0,
    FFX_API_RESOURCE_USAGE_READ_ONLY = 0,
    FFX_API_RESOURCE_USAGE_UAV = 2,
    FFX_API_RESOURCE_USAGE_DEPTHTARGET = 4,
    FFX_API_RESOURCE_STATE_UNORDERED_ACCESS = 2,
    FFX_API_RESOURCE_STATE_COMPUTE_READ = 4
};

typedef void *ffxContext;
typedef uint32_t ffxReturnCode_t;
typedef uint64_t ffxStructType_t;

typedef struct ffxApiHeader {
    ffxStructType_t type;
    struct ffxApiHeader *pNext;
} ffxApiHeader;

typedef void (*ffxApiMessage)(uint32_t type, const uint32_t *message);

typedef struct ffxAllocationCallbacks {
    void *pUserData;
    void *(*alloc)(void *pUserData, uint64_t size);
    void (*dealloc)(void *pUserData, void *pMem);
} ffxAllocationCallbacks;

typedef struct FfxApiDimensions2D {
    uint32_t width;
    uint32_t height;
} FfxApiDimensions2D;

typedef struct FfxApiFloatCoords2D {
    float x;
    float y;
} FfxApiFloatCoords2D;

typedef struct FfxApiResourceDescription {
    uint32_t type;
    uint32_t format;
    uint32_t width;
    uint32_t height;
    uint32_t depth;
    uint32_t mipCount;
    uint32_t flags;
    uint32_t usage;
} FfxApiResourceDescription;

typedef struct FfxApiResource {
    void *resource;
    FfxApiResourceDescription description;
    uint32_t state;
} FfxApiResource;

typedef struct VkDeviceContext {
    void *vkDevice;
    void *vkPhysicalDevice;
    void *vkDeviceProcAddr;
} VkDeviceContext;

typedef struct ffxCreateBackendVKDesc {
    ffxApiHeader header;
    VkDeviceContext deviceContext;
} ffxCreateBackendVKDesc;

typedef struct ffxCreateContextDescUpscale {
    ffxApiHeader header;
    uint32_t flags;
    FfxApiDimensions2D maxRenderSize;
    FfxApiDimensions2D maxUpscaleSize;
    ffxApiMessage fpMessage;
} ffxCreateContextDescUpscale;

typedef struct ffxCreateContextDescUpscaleVersion {
    ffxApiHeader header;
    uint32_t version;
} ffxCreateContextDescUpscaleVersion;

typedef struct ffxOverrideVersion {
    ffxApiHeader header;
    uint64_t versionId;
} ffxOverrideVersion;

typedef struct ffxDispatchDescUpscale {
    ffxApiHeader header;
    void *commandList;
    FfxApiResource color;
    FfxApiResource depth;
    FfxApiResource motionVectors;
    FfxApiResource exposure;
    FfxApiResource reactive;
    FfxApiResource transparencyAndComposition;
    FfxApiResource output;
    FfxApiFloatCoords2D jitterOffset;
    FfxApiFloatCoords2D motionVectorScale;
    FfxApiDimensions2D renderSize;
    FfxApiDimensions2D upscaleSize;
    bool enableSharpening;
    float sharpness;
    float frameTimeDelta;
    float preExposure;
    bool reset;
    float cameraNear;
    float cameraFar;
    float cameraFovAngleVertical;
    float viewSpaceToMetersFactor;
    uint32_t flags;
} ffxDispatchDescUpscale;

typedef struct ffxQueryGetProviderVersion {
    ffxApiHeader header;
    uint64_t versionId;
    const char *versionName;
} ffxQueryGetProviderVersion;

typedef struct ffxQueryDescUpscaleGetRenderResolutionFromQualityMode {
    ffxApiHeader header;
    uint32_t displayWidth;
    uint32_t displayHeight;
    uint32_t qualityMode;
    uint32_t *pOutRenderWidth;
    uint32_t *pOutRenderHeight;
} ffxQueryDescUpscaleGetRenderResolutionFromQualityMode;

typedef struct ffxQueryDescUpscaleGetJitterPhaseCount {
    ffxApiHeader header;
    uint32_t renderWidth;
    uint32_t displayWidth;
    int32_t *pOutPhaseCount;
} ffxQueryDescUpscaleGetJitterPhaseCount;

typedef struct ffxQueryDescUpscaleGetJitterOffset {
    ffxApiHeader header;
    int32_t index;
    int32_t phaseCount;
    float *pOutX;
    float *pOutY;
} ffxQueryDescUpscaleGetJitterOffset;

_Static_assert(sizeof(ffxApiHeader) == 16, "ffxApiHeader ABI mismatch");
_Static_assert(sizeof(FfxApiDimensions2D) == 8, "FfxApiDimensions2D ABI mismatch");
_Static_assert(sizeof(FfxApiFloatCoords2D) == 8, "FfxApiFloatCoords2D ABI mismatch");
_Static_assert(sizeof(FfxApiResourceDescription) == 32, "FfxApiResourceDescription ABI mismatch");
_Static_assert(sizeof(FfxApiResource) == 48, "FfxApiResource ABI mismatch");
_Static_assert(sizeof(VkDeviceContext) == 24, "VkDeviceContext ABI mismatch");
_Static_assert(sizeof(ffxCreateBackendVKDesc) == 40, "ffxCreateBackendVKDesc ABI mismatch");
_Static_assert(sizeof(ffxCreateContextDescUpscale) == 48, "ffxCreateContextDescUpscale ABI mismatch");
_Static_assert(sizeof(ffxCreateContextDescUpscaleVersion) == 24, "ffxCreateContextDescUpscaleVersion ABI mismatch");
_Static_assert(sizeof(ffxOverrideVersion) == 24, "ffxOverrideVersion ABI mismatch");
_Static_assert(sizeof(ffxDispatchDescUpscale) == 432, "ffxDispatchDescUpscale ABI mismatch");
_Static_assert(offsetof(ffxDispatchDescUpscale, flags) == 428, "ffxDispatchDescUpscale::flags offset mismatch");
_Static_assert(sizeof(ffxQueryGetProviderVersion) == 32, "ffxQueryGetProviderVersion ABI mismatch");

// --- Flat Blood-facing ABI descriptors ---

typedef struct ZfsrUpscaleCreateDesc {
    uint64_t vk_device;
    uint64_t vk_physical_device;
    uint64_t vk_get_device_proc_addr;
    uint64_t version_override;
    uint32_t max_render_width;
    uint32_t max_render_height;
    uint32_t max_upscale_width;
    uint32_t max_upscale_height;
    uint32_t flags;
    uint32_t pin_fsr412;
} ZfsrUpscaleCreateDesc;

typedef struct ZfsrUpscaleDispatchDesc {
    uint64_t command_buffer;
    uint64_t color_image;
    uint64_t depth_image;
    uint64_t motion_image;
    uint64_t output_image;
    uint32_t color_format;
    uint32_t depth_format;
    uint32_t motion_format;
    uint32_t output_format;
    uint32_t render_width;
    uint32_t render_height;
    uint32_t upscale_width;
    uint32_t upscale_height;
    float jitter_x;
    float jitter_y;
    float motion_scale_x;
    float motion_scale_y;
    float sharpness;
    float frame_time_delta_ms;
    float pre_exposure;
    float camera_near;
    float camera_far;
    float camera_fov_y;
    float view_space_to_meters;
    uint32_t enable_sharpening;
    uint32_t reset;
    uint32_t flags;
} ZfsrUpscaleDispatchDesc;

typedef struct ZfsrJitterOffset {
    float x;
    float y;
} ZfsrJitterOffset;

typedef struct ZfsrRenderResolution {
    uint32_t width;
    uint32_t height;
} ZfsrRenderResolution;

typedef struct ZfsrProviderVersion {
    uint64_t version_id;
} ZfsrProviderVersion;

_Static_assert(sizeof(ZfsrUpscaleCreateDesc) == 56, "ZfsrUpscaleCreateDesc must be 56 bytes");
_Static_assert(sizeof(ZfsrUpscaleDispatchDesc) == 128, "ZfsrUpscaleDispatchDesc must be 128 bytes");
_Static_assert(sizeof(ZfsrJitterOffset) == 8, "ZfsrJitterOffset must be 8 bytes");
_Static_assert(sizeof(ZfsrRenderResolution) == 8, "ZfsrRenderResolution must be 8 bytes");
_Static_assert(sizeof(ZfsrProviderVersion) == 8, "ZfsrProviderVersion must be 8 bytes");

// --- Dynamic library state ---

typedef ffxReturnCode_t (*PFN_ffxCreateContext)(
    ffxContext *context,
    ffxApiHeader *desc,
    const ffxAllocationCallbacks *memCb
);
typedef ffxReturnCode_t (*PFN_ffxDestroyContext)(
    ffxContext *context,
    const ffxAllocationCallbacks *memCb
);
typedef ffxReturnCode_t (*PFN_ffxQuery)(
    ffxContext *context,
    ffxApiHeader *desc
);
typedef ffxReturnCode_t (*PFN_ffxDispatch)(
    ffxContext *context,
    const ffxApiHeader *desc
);
typedef int (*PFN_ffxvkLoad)(const char *directory);
typedef const char *(*PFN_ffxvkError)(void);
typedef int (*PFN_ffxvkFsr4Model)(const char *model);

static struct {
    void *handle;
    PFN_ffxCreateContext create_context;
    PFN_ffxDestroyContext destroy_context;
    PFN_ffxQuery query;
    PFN_ffxDispatch dispatch;
    PFN_ffxvkLoad vk_load;
    PFN_ffxvkError vk_error;
    PFN_ffxvkFsr4Model vk_fsr4_model;
    char last_error[512];
} g_fsr;

static void set_error(const char *msg) {
    if (msg == NULL) {
        g_fsr.last_error[0] = '\0';
        return;
    }
    size_t len = strlen(msg);
    if (len >= sizeof(g_fsr.last_error)) {
        len = sizeof(g_fsr.last_error) - 1;
    }
    memcpy(g_fsr.last_error, msg, len);
    g_fsr.last_error[len] = '\0';
}

static bool load_symbol(void *handle, const char *name, void *out_fn, size_t fn_size) {
    dlerror();
    void *sym = dlsym(handle, name);
    const char *err = dlerror();
    if (err != NULL || sym == NULL) {
        set_error(err != NULL ? err : "dlsym returned NULL");
        return false;
    }
    memcpy(out_fn, &sym, fn_size);
    return true;
}

static void load_optional_symbol(void *handle, const char *name, void *out_fn, size_t fn_size) {
    dlerror();
    void *sym = dlsym(handle, name);
    if (dlerror() == NULL && sym != NULL) {
        memcpy(out_fn, &sym, fn_size);
    }
}

static void *try_dlopen_path(const char *path) {
    dlerror();
    void *h = dlopen(path, RTLD_NOW | RTLD_LOCAL);
    if (h == NULL) {
        const char *err = dlerror();
        set_error(err != NULL ? err : "dlopen failed");
    }
    return h;
}

static FfxApiResource make_tex2d_resource(
    uint64_t vk_image,
    uint32_t format,
    uint32_t width,
    uint32_t height,
    uint32_t usage,
    uint32_t state
) {
    FfxApiResource res;
    memset(&res, 0, sizeof(res));
    res.resource = (void *)(uintptr_t)vk_image;
    res.description.type = FFX_API_RESOURCE_TYPE_TEXTURE2D;
    res.description.format = format;
    res.description.width = width;
    res.description.height = height;
    res.description.depth = 1;
    res.description.mipCount = 1;
    res.description.flags = FFX_API_RESOURCE_FLAGS_NONE;
    res.description.usage = usage;
    res.state = state;
    return res;
}

// --- Exported C11 Shim Symbols (`zfsr_*`) ---

int32_t zfsr_load_library(const char *path) {
    if (g_fsr.handle != NULL) {
        return 0;
    }
    set_error("");

    void *handle = NULL;
    bool path_is_dir = false;
    char candidate[1024];

    if (path == NULL || path[0] == '\0') {
        handle = try_dlopen_path("libamd_fidelityfx_vk.so");
    } else {
        struct stat st;
        if (stat(path, &st) == 0 && S_ISDIR(st.st_mode)) {
            path_is_dir = true;
            int n = snprintf(candidate, sizeof(candidate), "%s/libamd_fidelityfx_vk.so", path);
            if (n > 0 && (size_t)n < sizeof(candidate)) {
                handle = try_dlopen_path(candidate);
            }
            if (handle == NULL) {
                n = snprintf(candidate, sizeof(candidate), "%s/libffx_vk_linux.so", path);
                if (n > 0 && (size_t)n < sizeof(candidate)) {
                    handle = try_dlopen_path(candidate);
                }
            }
        } else {
            handle = try_dlopen_path(path);
        }
    }

    if (handle == NULL) {
        return -1;
    }

    PFN_ffxCreateContext fn_create = NULL;
    PFN_ffxDestroyContext fn_destroy = NULL;
    PFN_ffxQuery fn_query = NULL;
    PFN_ffxDispatch fn_dispatch = NULL;

    if (!load_symbol(handle, "ffxCreateContext", &fn_create, sizeof(fn_create)) ||
        !load_symbol(handle, "ffxDestroyContext", &fn_destroy, sizeof(fn_destroy)) ||
        !load_symbol(handle, "ffxQuery", &fn_query, sizeof(fn_query)) ||
        !load_symbol(handle, "ffxDispatch", &fn_dispatch, sizeof(fn_dispatch))) {
        dlclose(handle);
        return -1;
    }

    PFN_ffxvkLoad fn_vk_load = NULL;
    PFN_ffxvkError fn_vk_error = NULL;
    PFN_ffxvkFsr4Model fn_vk_model = NULL;
    load_optional_symbol(handle, "ffxvkLoad", &fn_vk_load, sizeof(fn_vk_load));
    load_optional_symbol(handle, "ffxvkError", &fn_vk_error, sizeof(fn_vk_error));
    load_optional_symbol(handle, "ffxvkFsr4Model", &fn_vk_model, sizeof(fn_vk_model));

    if (path_is_dir && fn_vk_load != NULL) {
        if (fn_vk_load(path) != 0) {
            set_error(fn_vk_error != NULL ? fn_vk_error() : "ffxvkLoad failed");
            dlclose(handle);
            return -1;
        }
        if (fn_vk_model != NULL && fn_vk_model(NULL) != 0) {
            set_error(fn_vk_error != NULL ? fn_vk_error() : "ffxvkFsr4Model failed");
            dlclose(handle);
            return -1;
        }
    }

    g_fsr.handle = handle;
    g_fsr.create_context = fn_create;
    g_fsr.destroy_context = fn_destroy;
    g_fsr.query = fn_query;
    g_fsr.dispatch = fn_dispatch;
    g_fsr.vk_load = fn_vk_load;
    g_fsr.vk_error = fn_vk_error;
    g_fsr.vk_fsr4_model = fn_vk_model;
    return 0;
}

void zfsr_unload_library(void) {
    if (g_fsr.handle != NULL) {
        dlclose(g_fsr.handle);
    }
    memset(&g_fsr, 0, sizeof(g_fsr));
}

int32_t zfsr_is_loaded(void) {
    return g_fsr.handle != NULL ? 1 : 0;
}

size_t zfsr_get_last_error(uint8_t *buf, size_t cap) {
    if (buf == NULL || cap == 0) {
        return 0;
    }
    size_t len = strlen(g_fsr.last_error);
    if (len > cap) {
        len = cap;
    }
    if (len > 0) {
        memcpy(buf, g_fsr.last_error, len);
    }
    return len;
}

uint64_t zfsr_create_context(const ZfsrUpscaleCreateDesc *desc) {
    if (g_fsr.create_context == NULL) {
        set_error("FSR library not loaded");
        return 0;
    }
    if (desc == NULL ||
        desc->vk_device == 0 ||
        desc->vk_physical_device == 0 ||
        desc->max_render_width == 0 ||
        desc->max_render_height == 0 ||
        desc->max_render_width > desc->max_upscale_width ||
        desc->max_render_height > desc->max_upscale_height) {
        set_error("invalid UpscaleCreateDesc");
        return 0;
    }

    ffxCreateContextDescUpscaleVersion version_desc;
    memset(&version_desc, 0, sizeof(version_desc));
    version_desc.header.type = FFX_DESC_UPSCALE_VERSION;
    version_desc.version = FFX_UPSCALER_VERSION;

    ffxOverrideVersion pin_desc;
    memset(&pin_desc, 0, sizeof(pin_desc));
    pin_desc.header.type = FFX_API_DESC_TYPE_OVERRIDE_VERSION;
    pin_desc.header.pNext = &version_desc.header;
    pin_desc.versionId = desc->version_override != 0 ? desc->version_override : FFX_PROVIDER_FSR412;

    ffxCreateBackendVKDesc backend_desc;
    memset(&backend_desc, 0, sizeof(backend_desc));
    backend_desc.header.type = FFX_DESC_BACKEND_VK;
    backend_desc.header.pNext = (desc->pin_fsr412 != 0 || desc->version_override != 0)
        ? &pin_desc.header
        : NULL;
    backend_desc.deviceContext.vkDevice = (void *)(uintptr_t)desc->vk_device;
    backend_desc.deviceContext.vkPhysicalDevice = (void *)(uintptr_t)desc->vk_physical_device;
    backend_desc.deviceContext.vkDeviceProcAddr = (void *)(uintptr_t)desc->vk_get_device_proc_addr;

    ffxCreateContextDescUpscale upscale_desc;
    memset(&upscale_desc, 0, sizeof(upscale_desc));
    upscale_desc.header.type = FFX_DESC_UPSCALE;
    upscale_desc.header.pNext = &backend_desc.header;
    upscale_desc.flags = desc->flags;
    upscale_desc.maxRenderSize.width = desc->max_render_width;
    upscale_desc.maxRenderSize.height = desc->max_render_height;
    upscale_desc.maxUpscaleSize.width = desc->max_upscale_width;
    upscale_desc.maxUpscaleSize.height = desc->max_upscale_height;
    upscale_desc.fpMessage = NULL;

    ffxContext ctx = NULL;
    ffxReturnCode_t rc = g_fsr.create_context(&ctx, &upscale_desc.header, NULL);
    if (rc != FFX_API_RETURN_OK || ctx == NULL) {
        char msg[128];
        snprintf(msg, sizeof(msg), "ffxCreateContext failed (code %u)", rc);
        set_error(msg);
        return 0;
    }
    return (uint64_t)(uintptr_t)ctx;
}

int32_t zfsr_destroy_context(uint64_t ctx_handle) {
    if (ctx_handle == 0) {
        return FFX_API_RETURN_OK;
    }
    if (g_fsr.destroy_context == NULL) {
        set_error("FSR library not loaded");
        return FFX_API_RETURN_ERROR;
    }
    ffxContext ctx = (ffxContext)(uintptr_t)ctx_handle;
    ffxReturnCode_t rc = g_fsr.destroy_context(&ctx, NULL);
    if (rc != FFX_API_RETURN_OK) {
        char msg[128];
        snprintf(msg, sizeof(msg), "ffxDestroyContext failed (code %u)", rc);
        set_error(msg);
    }
    return (int32_t)rc;
}

int32_t zfsr_dispatch(uint64_t ctx_handle, const ZfsrUpscaleDispatchDesc *desc) {
    if (g_fsr.dispatch == NULL) {
        set_error("FSR library not loaded");
        return FFX_API_RETURN_ERROR;
    }
    if (ctx_handle == 0 || desc == NULL || desc->command_buffer == 0) {
        set_error("invalid UpscaleDispatchDesc");
        return FFX_API_RETURN_ERROR_PARAMETER;
    }

    ffxDispatchDescUpscale dispatch;
    memset(&dispatch, 0, sizeof(dispatch));
    dispatch.header.type = FFX_DESC_DISPATCH_UPSCALE;
    dispatch.commandList = (void *)(uintptr_t)desc->command_buffer;
    dispatch.color = make_tex2d_resource(
        desc->color_image,
        desc->color_format,
        desc->render_width,
        desc->render_height,
        FFX_API_RESOURCE_USAGE_READ_ONLY,
        FFX_API_RESOURCE_STATE_COMPUTE_READ
    );
    dispatch.depth = make_tex2d_resource(
        desc->depth_image,
        desc->depth_format,
        desc->render_width,
        desc->render_height,
        FFX_API_RESOURCE_USAGE_DEPTHTARGET,
        FFX_API_RESOURCE_STATE_COMPUTE_READ
    );
    dispatch.motionVectors = make_tex2d_resource(
        desc->motion_image,
        desc->motion_format,
        desc->render_width,
        desc->render_height,
        FFX_API_RESOURCE_USAGE_READ_ONLY,
        FFX_API_RESOURCE_STATE_COMPUTE_READ
    );
    dispatch.output = make_tex2d_resource(
        desc->output_image,
        desc->output_format,
        desc->upscale_width,
        desc->upscale_height,
        FFX_API_RESOURCE_USAGE_UAV,
        FFX_API_RESOURCE_STATE_UNORDERED_ACCESS
    );
    dispatch.jitterOffset.x = desc->jitter_x;
    dispatch.jitterOffset.y = desc->jitter_y;
    dispatch.motionVectorScale.x = desc->motion_scale_x;
    dispatch.motionVectorScale.y = desc->motion_scale_y;
    dispatch.renderSize.width = desc->render_width;
    dispatch.renderSize.height = desc->render_height;
    dispatch.upscaleSize.width = desc->upscale_width;
    dispatch.upscaleSize.height = desc->upscale_height;
    dispatch.enableSharpening = desc->enable_sharpening != 0;
    dispatch.sharpness = desc->sharpness;
    dispatch.frameTimeDelta = desc->frame_time_delta_ms;
    dispatch.preExposure = desc->pre_exposure;
    dispatch.reset = desc->reset != 0;
    dispatch.cameraNear = desc->camera_near;
    dispatch.cameraFar = desc->camera_far;
    dispatch.cameraFovAngleVertical = desc->camera_fov_y;
    dispatch.viewSpaceToMetersFactor = desc->view_space_to_meters;
    dispatch.flags = desc->flags;

    ffxContext ctx = (ffxContext)(uintptr_t)ctx_handle;
    ffxReturnCode_t rc = g_fsr.dispatch(&ctx, &dispatch.header);
    if (rc != FFX_API_RETURN_OK) {
        char msg[128];
        snprintf(msg, sizeof(msg), "ffxDispatch failed (code %u)", rc);
        set_error(msg);
    }
    return (int32_t)rc;
}

int32_t zfsr_query_provider_version(uint64_t ctx_handle, ZfsrProviderVersion *out_ver) {
    if (g_fsr.query == NULL || ctx_handle == 0 || out_ver == NULL) {
        return FFX_API_RETURN_ERROR_PARAMETER;
    }
    ffxQueryGetProviderVersion q;
    memset(&q, 0, sizeof(q));
    q.header.type = FFX_API_QUERY_DESC_TYPE_GET_PROVIDER_VERSION;
    ffxContext ctx = (ffxContext)(uintptr_t)ctx_handle;
    ffxReturnCode_t rc = g_fsr.query(&ctx, &q.header);
    if (rc == FFX_API_RETURN_OK) {
        out_ver->version_id = q.versionId;
    }
    return (int32_t)rc;
}

int32_t zfsr_query_jitter_phase_count(
    uint64_t ctx_handle,
    uint32_t render_width,
    uint32_t display_width
) {
    if (g_fsr.query == NULL || render_width == 0 || display_width == 0) {
        return -1;
    }
    int32_t phase_count = 0;
    ffxQueryDescUpscaleGetJitterPhaseCount q;
    memset(&q, 0, sizeof(q));
    q.header.type = FFX_DESC_QUERY_JITTER_PHASE_COUNT;
    q.renderWidth = render_width;
    q.displayWidth = display_width;
    q.pOutPhaseCount = &phase_count;

    ffxContext ctx = (ffxContext)(uintptr_t)ctx_handle;
    ffxContext *ctx_ptr = ctx_handle != 0 ? &ctx : NULL;
    ffxReturnCode_t rc = g_fsr.query(ctx_ptr, &q.header);
    if (rc != FFX_API_RETURN_OK) {
        return -1;
    }
    return phase_count;
}

int32_t zfsr_query_jitter_offset(
    uint64_t ctx_handle,
    int32_t index,
    int32_t phase_count,
    ZfsrJitterOffset *out_offset
) {
    if (g_fsr.query == NULL || out_offset == NULL || phase_count <= 0) {
        return FFX_API_RETURN_ERROR_PARAMETER;
    }
    float x = 0.0f;
    float y = 0.0f;
    ffxQueryDescUpscaleGetJitterOffset q;
    memset(&q, 0, sizeof(q));
    q.header.type = FFX_DESC_QUERY_JITTER_OFFSET;
    q.index = index;
    q.phaseCount = phase_count;
    q.pOutX = &x;
    q.pOutY = &y;

    ffxContext ctx = (ffxContext)(uintptr_t)ctx_handle;
    ffxContext *ctx_ptr = ctx_handle != 0 ? &ctx : NULL;
    ffxReturnCode_t rc = g_fsr.query(ctx_ptr, &q.header);
    if (rc == FFX_API_RETURN_OK) {
        out_offset->x = x;
        out_offset->y = y;
    }
    return (int32_t)rc;
}

int32_t zfsr_query_render_resolution(
    uint64_t ctx_handle,
    uint32_t display_width,
    uint32_t display_height,
    uint32_t quality_mode,
    ZfsrRenderResolution *out_res
) {
    if (g_fsr.query == NULL || out_res == NULL || display_width == 0 || display_height == 0) {
        return FFX_API_RETURN_ERROR_PARAMETER;
    }
    uint32_t rw = 0;
    uint32_t rh = 0;
    ffxQueryDescUpscaleGetRenderResolutionFromQualityMode q;
    memset(&q, 0, sizeof(q));
    q.header.type = FFX_DESC_QUERY_RENDER_RESOLUTION;
    q.displayWidth = display_width;
    q.displayHeight = display_height;
    q.qualityMode = quality_mode;
    q.pOutRenderWidth = &rw;
    q.pOutRenderHeight = &rh;

    ffxContext ctx = (ffxContext)(uintptr_t)ctx_handle;
    ffxContext *ctx_ptr = ctx_handle != 0 ? &ctx : NULL;
    ffxReturnCode_t rc = g_fsr.query(ctx_ptr, &q.header);
    if (rc == FFX_API_RETURN_OK) {
        out_res->width = rw;
        out_res->height = rh;
    }
    return (int32_t)rc;
}
