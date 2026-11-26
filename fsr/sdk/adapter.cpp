#include "adapter.h"
#include "ffx_vk_linux.h"
#include "gpu_constants.h"
#include <memory>
#include <optional>

#include <array>
#include <cmath>
#include <cstdio>
#include <cstring>

static_assert(FFX_UPSCALER_VERSION_MAJOR == 4 &&
              FFX_UPSCALER_VERSION_MINOR == 1 &&
              FFX_UPSCALER_VERSION_PATCH == 2);
static_assert(sizeof(ZeldaFsrSdkImage) == 24 && sizeof(ZeldaFsrSdkCamera) == 28 && sizeof(ZeldaFsrSdkFrame) == 160 && sizeof(ZeldaFsrSdkGpuCamera) == 24);

namespace {
constexpr uint64_t fsr412 = 0xf5a5ca1e01001002ULL;
thread_local char error[512] = {};
std::optional<bool> processGpuMode;
std::unique_ptr<GpuConstants> gpuConstants;

uint32_t failure(const char* action, uint32_t result) {
    std::snprintf(error, sizeof(error), "%s: FFX result %u", action, result);
    return result;
}

template<class Handle> Handle handle(uint64_t raw) {
    return reinterpret_cast<Handle>(static_cast<uintptr_t>(raw));
}

FfxApiResource resource(const ZeldaFsrSdkImage& image, uint32_t state) {
    VkImageCreateInfo info{};
    info.sType = VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO;
    info.imageType = VK_IMAGE_TYPE_2D;
    info.format = static_cast<VkFormat>(image.format);
    info.extent = {image.width, image.height, 1};
    info.mipLevels = 1;
    info.arrayLayers = 1;
    info.samples = VK_SAMPLE_COUNT_1_BIT;
    info.tiling = VK_IMAGE_TILING_OPTIMAL;
    info.usage = image.usage;
    VkImage raw = handle<VkImage>(image.image);
    return ffxApiGetResourceVK(reinterpret_cast<void*>(raw),
        ffxApiGetImageResourceDescriptionVK(raw, info, 0), state);
}

bool extent(const ZeldaFsrSdkImage& image, uint32_t w, uint32_t h,
            VkImageUsageFlags usage) {
    return image.image && image.width == w && image.height == h &&
        (image.usage & usage) == usage &&
        ffxApiGetSurfaceFormatVK(static_cast<VkFormat>(image.format)) !=
            FFX_API_SURFACE_FORMAT_UNKNOWN;
}

void message(uint32_t type, const wchar_t* text) {
    std::fprintf(stderr, "FSR SDK message %u: %ls\n", type, text);
}
}

extern "C" const char* zelda_fsr_sdk_error() { return error; }

extern "C" uint32_t zelda_fsr_sdk_create(
    const char* directory, uint64_t device, uint64_t physical,
    PFN_vkGetDeviceProcAddr proc, uint32_t rw, uint32_t rh,
    uint32_t ow, uint32_t oh, uint32_t gpu_camera, void** context) {
    if (!context) return failure("context output", FFX_API_RETURN_ERROR_PARAMETER);
    *context = nullptr;
    if (gpu_camera > 1 || (processGpuMode && *processGpuMode != bool(gpu_camera)))
        return failure("SDK GPU camera mode is fixed for the process", FFX_API_RETURN_ERROR_PARAMETER);
    if (!directory || !device || !physical || !proc || !rw || !rh ||
        rw > ow || rh > oh)
        return failure("context parameters", FFX_API_RETURN_ERROR_PARAMETER);
    if (ffxvkLoad(directory) != 0) {
        std::snprintf(error, sizeof(error), "ffxvkLoad: %s", ffxvkError());
        return FFX_API_RETURN_ERROR_RUNTIME_ERROR;
    }

    if (ffxvkFsr4Model(nullptr) != 0)
        return failure("select full hardware model", FFX_API_RETURN_ERROR_RUNTIME_ERROR);

    VkDeviceContext dc{handle<VkDevice>(device), handle<VkPhysicalDevice>(physical), proc};
    ffxQueryDescGetVersions versions{};
    versions.header.type = FFX_API_QUERY_DESC_TYPE_GET_VERSIONS;
    versions.createDescType = FFX_API_CREATE_CONTEXT_DESC_TYPE_UPSCALE;
    versions.device = &dc;
    uint64_t count = 0;
    versions.outputCount = &count;
    auto result = ffxQuery(nullptr, &versions.header);
    if (result != FFX_API_RETURN_OK) return failure("query versions", result);
    std::array<uint64_t, 256> ids{};
    std::array<const char*, 256> names{};
    if (!count || count > ids.size())
        return failure("invalid provider count", FFX_API_RETURN_NO_PROVIDER);
    const uint64_t capacity = count;
    versions.versionIds = ids.data();
    versions.versionNames = names.data();
    result = ffxQuery(nullptr, &versions.header);
    if (result != FFX_API_RETURN_OK) return failure("enumerate versions", result);
    if (count > capacity)
        return failure("provider count changed", FFX_API_RETURN_ERROR_RUNTIME_ERROR);
    bool available = false;
    for (uint64_t i = 0; i < count; ++i) {
        if (ids[i] == fsr412) available = true;
    }
    if (!available)
        return failure("FSR 4.1.2 unavailable; no FSR 3 fallback",
                       FFX_API_RETURN_NO_PROVIDER);

    ffxCreateContextDescUpscaleVersion version{};
    version.header.type = FFX_API_CREATE_CONTEXT_DESC_TYPE_UPSCALE_VERSION;
    version.version = FFX_UPSCALER_VERSION;
    ffxOverrideVersion pin{};
    pin.header.type = FFX_API_DESC_TYPE_OVERRIDE_VERSION;
    pin.header.pNext = &version.header;
    pin.versionId = fsr412;
    ffxCreateBackendVKDesc backend{};
    backend.header.type = FFX_API_CREATE_CONTEXT_DESC_TYPE_BACKEND_VK;
    backend.header.pNext = &pin.header;
    backend.deviceContext = dc;
    std::unique_ptr<GpuConstants> arena;
    ffxCreateBackendVKAllocationCallbacksDesc callbacks{};
    if (gpu_camera) {
        arena = std::make_unique<GpuConstants>(dc.vkDevice, dc.vkPhysicalDevice);
        if (!arena->ready()) return failure("GPU constants arena allocation", FFX_API_RETURN_ERROR_RUNTIME_ERROR);
        callbacks.header.type = FFX_API_CREATE_CONTEXT_DESC_TYPE_BACKEND_VK_ALLOCATION_CALLBACKS;
        callbacks.header.pNext = backend.header.pNext;
        callbacks.pfnFfxConstantBufferAllocator = &GpuConstants::callback;
        backend.header.pNext = &callbacks.header;
    }
    // The SDK allocator is global and cannot be unregistered by its public ABI.
    processGpuMode = bool(gpu_camera);
    ffxCreateContextDescUpscale up{};
    up.header.type = FFX_API_CREATE_CONTEXT_DESC_TYPE_UPSCALE;
    up.header.pNext = &backend.header;
    up.maxRenderSize = {rw, rh};
    up.maxUpscaleSize = {ow, oh};
    up.flags = FFX_UPSCALE_ENABLE_HIGH_DYNAMIC_RANGE |
               FFX_UPSCALE_ENABLE_AUTO_EXPOSURE;
    up.fpMessage = message;
    ffxContext ctx = nullptr;
    result = ffxCreateContext(&ctx, &up.header, nullptr);
    if (result != FFX_API_RETURN_OK) return failure("create context", result);
    if (!ctx) return failure("null SDK context", FFX_API_RETURN_ERROR_RUNTIME_ERROR);
    ffxQueryGetProviderVersion actual{};
    actual.header.type = FFX_API_QUERY_DESC_TYPE_GET_PROVIDER_VERSION;
    result = ffxQuery(&ctx, &actual.header);
    if (result != FFX_API_RETURN_OK || actual.versionId != fsr412) {
        const auto status = result != FFX_API_RETURN_OK ? result :
            FFX_API_RETURN_NO_PROVIDER;
        ffxDestroyContext(&ctx, nullptr);
        return failure("selected provider is not FSR 4.1.2", status);
    }
    ffxQueryDescUpscaleGetResourceRequirements requirements{};
    requirements.header.type = FFX_API_QUERY_DESC_TYPE_UPSCALE_GET_RESOURCE_REQUIREMENTS;
    result = ffxQuery(&ctx, &requirements.header);
    constexpr uint64_t supplied = FFX_API_QUERY_RESOURCE_INPUT_COLOR |
        FFX_API_QUERY_RESOURCE_INPUT_DEPTH | FFX_API_QUERY_RESOURCE_INPUT_MV |
        FFX_API_QUERY_RESOURCE_INPUT_EXPOSURE; // context uses automatic exposure
    if (result != FFX_API_RETURN_OK || (requirements.required_resources & ~supplied)) {
        ffxDestroyContext(&ctx, nullptr);
        return failure("SDK requires unavailable scene inputs",
            result != FFX_API_RETURN_OK ? result : FFX_API_RETURN_ERROR_PARAMETER);
    }
    std::fprintf(stderr, "FSR SDK selected provider %016llx %s (model not attested)\n",
        static_cast<unsigned long long>(actual.versionId),
        actual.versionName ? actual.versionName : "?");
    gpuConstants = std::move(arena);
    *context = ctx;
    return FFX_API_RETURN_OK;
}

static uint32_t record_impl(void* context, const ZeldaFsrSdkFrame* f) {
    if (!context || !f || !f->command)
        return failure("record parameters", FFX_API_RETURN_ERROR_PARAMETER);
    const auto rw = f->color.width, rh = f->color.height;
    const auto ow = f->output.width, oh = f->output.height;
    if (!rw || !rh || rw > ow || rh > oh ||
        !extent(f->color, rw, rh, VK_IMAGE_USAGE_SAMPLED_BIT) ||
        !extent(f->depth, rw, rh, VK_IMAGE_USAGE_SAMPLED_BIT) ||
        !extent(f->motion, rw, rh, VK_IMAGE_USAGE_SAMPLED_BIT) ||
        !extent(f->output, ow, oh, VK_IMAGE_USAGE_STORAGE_BIT) ||
        f->output.image == f->color.image || f->output.image == f->depth.image ||
        f->output.image == f->motion.image ||
        !ffxApiIsDepthFormat(static_cast<VkFormat>(f->depth.format)))
        return failure("scene images", FFX_API_RETURN_ERROR_PARAMETER);
    if (f->camera.valid != 1 || f->camera.reset > 1)
        return failure("GPU camera packet invalid", FFX_API_RETURN_ERROR_PARAMETER);
    const float scalars[] = {f->camera.jitter[0], f->camera.jitter[1], f->motion_scale[0],
        f->motion_scale[1], f->camera.near_plane, f->camera.far_plane, f->camera.fov_y,
        f->meters_per_unit, f->delta_ms, f->pre_exposure, f->sharpness};
    for (float value : scalars)
        if (!std::isfinite(value))
            return failure("nonfinite scene constants", FFX_API_RETURN_ERROR_PARAMETER);
    if (f->camera.near_plane <= 0 || f->camera.far_plane <= f->camera.near_plane ||
        f->camera.fov_y <= 0 || f->camera.fov_y >= 3.14159265f || f->meters_per_unit <= 0 ||
        f->delta_ms <= 0 || f->pre_exposure <= 0 ||
        f->sharpness < 0 || f->sharpness > 1)
        return failure("scene constant range", FFX_API_RETURN_ERROR_PARAMETER);
    // The official binary's dispatch ABI takes CPU values. This is the
    // single camera boundary. A GPU-buffer ABI must also preserve any host
    // reset-dependent resource scheduling, not just patch shader constants.
    ffxDispatchDescUpscale dispatch{};
    dispatch.header.type = FFX_API_DISPATCH_DESC_TYPE_UPSCALE;
    dispatch.commandList = handle<VkCommandBuffer>(f->command);
    dispatch.color = resource(f->color, FFX_API_RESOURCE_STATE_COMPUTE_READ);
    dispatch.depth = resource(f->depth, FFX_API_RESOURCE_STATE_COMPUTE_READ);
    dispatch.motionVectors = resource(f->motion, FFX_API_RESOURCE_STATE_COMPUTE_READ);
    dispatch.output = resource(f->output, FFX_API_RESOURCE_STATE_UNORDERED_ACCESS);
    dispatch.renderSize = {rw, rh};
    dispatch.upscaleSize = {ow, oh};
    dispatch.jitterOffset = {f->camera.jitter[0], f->camera.jitter[1]};
    dispatch.motionVectorScale = {f->motion_scale[0], f->motion_scale[1]};
    dispatch.enableSharpening = f->sharpen != 0;
    dispatch.sharpness = f->sharpness;
    dispatch.frameTimeDelta = f->delta_ms;
    dispatch.preExposure = f->pre_exposure;
    dispatch.reset = f->camera.reset != 0;
    dispatch.cameraNear = f->camera.near_plane;
    dispatch.cameraFar = f->camera.far_plane;
    dispatch.cameraFovAngleVertical = f->camera.fov_y;
    dispatch.viewSpaceToMetersFactor = f->meters_per_unit;
    ffxContext ctx = context;
    const auto result = ffxDispatch(&ctx, &dispatch.header);
    return result == FFX_API_RETURN_OK ? result : failure("dispatch", result);
}

extern "C" uint32_t zelda_fsr_sdk_record(void* context, const ZeldaFsrSdkFrame* f) {
    if (gpuConstants) return failure("GPU camera context requires GPU packet", FFX_API_RETURN_ERROR_PARAMETER);
    return record_impl(context, f);
}

extern "C" uint32_t zelda_fsr_sdk_record_gpu(void* context, const ZeldaFsrSdkFrame* f,
                                                const ZeldaFsrSdkGpuCamera* camera) {
    if (!context || !f || !camera || !gpuConstants || !gpuConstants->begin(*f, *camera))
        return failure("GPU camera parameters", FFX_API_RETURN_ERROR_PARAMETER);
    // EXPERIMENT: these scalars are identification sentinels, not scene data.
    // The allocator replaces jitter/reset/exposure in the actual GPU constant
    // buffer. The signed provider's host-side camera/reset branches still
    // require real Radeon A/B qualification, so this route is explicit opt-in.
    ZeldaFsrSdkFrame marked = *f;
    marked.camera = {{GpuConstants::jitter_x, GpuConstants::jitter_y}, camera->epoch_reset,
                     GpuConstants::fov_marker, GpuConstants::near_marker, GpuConstants::far_marker, 1};
    const auto result = record_impl(context, &marked);
    const bool qualified = gpuConstants->finish();
    if (result != FFX_API_RETURN_OK) return result;
    if (!qualified)
        return failure("GPU camera ABI not qualified; discard recorded command", FFX_API_RETURN_ERROR_RUNTIME_ERROR);
    return FFX_API_RETURN_OK;
}

extern "C" uint32_t zelda_fsr_sdk_destroy(void* context) {
    if (!context) return FFX_API_RETURN_OK;
    ffxContext ctx = context;
    const auto result = ffxDestroyContext(&ctx, nullptr);
    if (result == FFX_API_RETURN_OK) gpuConstants.reset();
    return result == FFX_API_RETURN_OK ? result : failure("destroy", result);
}
