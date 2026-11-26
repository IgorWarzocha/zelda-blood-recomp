// Narrow native ABI for the SDK 2.4 provider. No private AMD constants or shaders.
#pragma once
#include <stdint.h>
#include <vulkan/vulkan.h>

struct ZeldaFsrSdkImage {
    uint64_t image;
    uint32_t format, width, height, usage;
};

struct ZeldaFsrSdkFrame {
    uint64_t command;
    ZeldaFsrSdkImage color, depth, motion, output;
    float jitter[2], motion_scale[2];
    float near_plane, far_plane, fov_y, meters_per_unit;
    float delta_ms, pre_exposure, sharpness;
    uint32_t reset, sharpen;
};

extern "C" {
const char* zelda_fsr_sdk_error();
uint32_t zelda_fsr_sdk_create(const char* directory, uint64_t device,
                              uint64_t physical, PFN_vkGetDeviceProcAddr proc,
                              uint32_t render_width, uint32_t render_height,
                              uint32_t output_width, uint32_t output_height,
                              void** context);
uint32_t zelda_fsr_sdk_record(void* context, const ZeldaFsrSdkFrame* frame);
uint32_t zelda_fsr_sdk_destroy(void* context);
}
