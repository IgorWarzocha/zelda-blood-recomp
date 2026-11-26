// Narrow native ABI for the SDK 2.4 provider. No private AMD constants or shaders.
#pragma once
#include <stdint.h>
#include <vulkan/vulkan.h>

struct ZeldaFsrSdkImage {
    uint64_t image;
    uint32_t format, width, height, usage;
};

struct ZeldaFsrSdkCamera {
    float jitter[2];
    uint32_t reset;
    float fov_y, near_plane, far_plane;
    uint32_t valid;
};

struct ZeldaFsrSdkFrame {
    uint64_t command;
    ZeldaFsrSdkImage color, depth, motion, output;
    ZeldaFsrSdkCamera camera;
    float motion_scale[2];
    float meters_per_unit, delta_ms, pre_exposure, sharpness;
    uint32_t sharpen;
};

// GPU packet offsets: jitter 0, reset 8, previous exposure 28.
// Caller retires slot N before reuse and releases the camera buffer to COPY.
struct ZeldaFsrSdkGpuCamera {
    uint64_t buffer, offset;
    uint32_t slot, epoch_reset;
};

extern "C" {
const char* zelda_fsr_sdk_error();
uint32_t zelda_fsr_sdk_create(const char* directory, uint64_t device,
                              uint64_t physical, PFN_vkGetDeviceProcAddr proc,
                              uint32_t render_width, uint32_t render_height,
                              uint32_t output_width, uint32_t output_height,
                              uint32_t gpu_camera, void** context);
uint32_t zelda_fsr_sdk_record(void* context, const ZeldaFsrSdkFrame* frame);
uint32_t zelda_fsr_sdk_record_gpu(void* context, const ZeldaFsrSdkFrame* frame,
                                  const ZeldaFsrSdkGpuCamera* camera);
uint32_t zelda_fsr_sdk_destroy(void* context);
}
