#pragma once
#include "adapter.h"
#include "ffx_vk_linux.h"
#include <vector>

// Qualification-only GPU-input SDK backend. Never guesses a silently accepted
// constant layout. The official SDK still owns all pipelines and model work.
class GpuConstants {
public:
    GpuConstants(VkDevice device, VkPhysicalDevice physical);
    ~GpuConstants();
    bool ready() const { return buffer_ && memory_; }
    bool begin(const ZeldaFsrSdkFrame&, const ZeldaFsrSdkGpuCamera&);
    bool finish() const { return found_ && !failed_; }
    FfxApiConstantBufferAllocation allocate(void*, uint64_t);
    static FfxApiConstantBufferAllocation callback(void*, uint64_t);
    static constexpr float jitter_x = 0.3125f, jitter_y = -0.4375f;
    static constexpr float near_marker = 0.123046875f, far_marker = 9876.125f, fov_marker = 0.876953125f;
private:
    VkDevice device_;
    VkBuffer buffer_{};
    VkDeviceMemory memory_{};
    VkDeviceSize alignment_{}, slotSize_{}, cursor_{}, limit_{}, lastOffset_{};
    VkCommandBuffer command_{};
    VkBuffer camera_{};
    VkDeviceSize cameraOffset_{};
    uint32_t rw_{}, rh_{}, ow_{}, oh_{};
    bool found_{}, failed_{};
    std::vector<uint8_t> last_;
};
