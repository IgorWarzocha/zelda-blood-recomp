#include "gpu_constants.h"
#include <algorithm>
#include <bit>
#include <cstring>
#include <cstdio>

namespace {
thread_local GpuConstants* active = nullptr;
constexpr unsigned slots = 8;
// Candidate offsets from the documented legacy MLSR block. They are NOT
// accepted as 4.1.2 ABI until the live provider supplies this exact layout
// with the sentinel and extent checks below and Radeon A/B passes.
constexpr uint64_t mlsr_size = 104;
constexpr uint64_t jitter_offset = 24, reset_offset = 72, previous_exposure_offset = 88;
VkDeviceSize aligned(VkDeviceSize value, VkDeviceSize alignment) {
    return ((value + alignment - 1) / alignment) * alignment;
}
}

GpuConstants::GpuConstants(VkDevice device, VkPhysicalDevice physical) : device_(device) {
    VkPhysicalDeviceProperties props{};
    vkGetPhysicalDeviceProperties(physical, &props);
    alignment_ = std::max<VkDeviceSize>(4, props.limits.minUniformBufferOffsetAlignment);
    slotSize_ = aligned(std::max<VkDeviceSize>(65536, alignment_ * 256), alignment_);
    VkBufferCreateInfo info{VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO};
    info.size = slots * slotSize_;
    info.usage = VK_BUFFER_USAGE_UNIFORM_BUFFER_BIT | VK_BUFFER_USAGE_TRANSFER_DST_BIT;
    info.sharingMode = VK_SHARING_MODE_EXCLUSIVE;
    if (vkCreateBuffer(device_, &info, nullptr, &buffer_) != VK_SUCCESS) { buffer_ = {}; return; }
    VkMemoryRequirements need{};
    vkGetBufferMemoryRequirements(device_, buffer_, &need);
    VkPhysicalDeviceMemoryProperties mem{};
    vkGetPhysicalDeviceMemoryProperties(physical, &mem);
    for (uint32_t i = 0; i < mem.memoryTypeCount; ++i) {
        if (!(need.memoryTypeBits & (1u << i)) ||
            !(mem.memoryTypes[i].propertyFlags & VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT)) continue;
        VkMemoryAllocateInfo alloc{VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO};
        alloc.allocationSize = need.size;
        alloc.memoryTypeIndex = i;
        if (vkAllocateMemory(device_, &alloc, nullptr, &memory_) != VK_SUCCESS) { memory_ = {}; continue; }
        if (vkBindBufferMemory(device_, buffer_, memory_, 0) == VK_SUCCESS) break;
        vkFreeMemory(device_, memory_, nullptr);
        memory_ = {};
    }
    last_.reserve(65536);
}
GpuConstants::~GpuConstants() {
    if (active == this) active = nullptr;
    if (buffer_) vkDestroyBuffer(device_, buffer_, nullptr);
    if (memory_) vkFreeMemory(device_, memory_, nullptr);
}
bool GpuConstants::begin(const ZeldaFsrSdkFrame& frame, const ZeldaFsrSdkGpuCamera& camera) {
    if (active || !ready() || camera.slot >= slots || !camera.buffer || camera.offset % 4 ||
        camera.epoch_reset > 1 || frame.pre_exposure != 1.0f || !frame.command) return false;
    command_ = reinterpret_cast<VkCommandBuffer>(frame.command);
    camera_ = reinterpret_cast<VkBuffer>(camera.buffer);
    if (camera_ == buffer_) return false;
    cameraOffset_ = camera.offset;
    cursor_ = camera.slot * slotSize_;
    limit_ = cursor_ + slotSize_;
    rw_ = frame.color.width; rh_ = frame.color.height;
    ow_ = frame.output.width; oh_ = frame.output.height;
    found_ = failed_ = false;
    last_.clear();
    active = this;
    return true;
}
bool GpuConstants::finish() {
    if (active != this) return false;
    active = nullptr;
    return found_ && !failed_;
}
FfxApiConstantBufferAllocation GpuConstants::callback(void* data, uint64_t size) {
    return active ? active->allocate(data, size) : FfxApiConstantBufferAllocation{};
}
FfxApiConstantBufferAllocation GpuConstants::allocate(void* data, uint64_t size) {
    FfxApiConstantBufferAllocation a{};
    a.resource.resource = buffer_;
    if (!data || !size || size % 4 || size > 65536 || size > limit_ - cursor_) {
        failed_ = true;
        a.handle = limit_ - slotSize_; // command is discarded; keep descriptor in allocation
        return a;
    }
    if (last_.size() == size && std::memcmp(last_.data(), data, size) == 0) {
        a.handle = lastOffset_;
        return a;
    }
    a.handle = cursor_;
    const auto word = [&](uint64_t at) {
        uint32_t value; std::memcpy(&value, static_cast<uint8_t*>(data) + at, 4); return value;
    };
    const auto bits = [](float x) { return std::bit_cast<uint32_t>(x); };
    const bool mlsr = size == mlsr_size && word(jitter_offset) == bits(jitter_x) &&
        word(jitter_offset + 4) == bits(jitter_y) && word(64) == ow_ && word(68) == oh_ &&
        word(76) == rw_ && word(80) == rh_ && word(84) == bits(1.0f) &&
        word(reset_offset) <= 1 && (word(previous_exposure_offset) == 0 ||
        word(previous_exposure_offset) == bits(1.0f));
    // Do not submit a dispatch if any other recognized sentinel remains.
    // Radeon verification must also check shader reflection and derived camera
    // values, because this direct-word scan cannot prove their absence.
    for (uint64_t at = 0; at < size; at += 4) {
        if (mlsr && (at == jitter_offset || at == jitter_offset + 4)) continue;
        const auto value = word(at);
        if (value == bits(jitter_x) || value == bits(jitter_y) ||
            value == bits(near_marker) || value == bits(far_marker) || value == bits(fov_marker)) failed_ = true;
    }
    vkCmdUpdateBuffer(command_, buffer_, cursor_, size, data);
    VkBufferMemoryBarrier2 barrier{VK_STRUCTURE_TYPE_BUFFER_MEMORY_BARRIER_2};
    barrier.buffer = buffer_; barrier.offset = cursor_; barrier.size = size;
    barrier.srcQueueFamilyIndex = barrier.dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED;
    barrier.srcStageMask = VK_PIPELINE_STAGE_2_ALL_TRANSFER_BIT;
    barrier.srcAccessMask = VK_ACCESS_2_TRANSFER_WRITE_BIT;
    VkDependencyInfo dep{VK_STRUCTURE_TYPE_DEPENDENCY_INFO};
    dep.bufferMemoryBarrierCount = 1; dep.pBufferMemoryBarriers = &barrier;
    if (mlsr) {
        barrier.dstStageMask = VK_PIPELINE_STAGE_2_ALL_TRANSFER_BIT;
        barrier.dstAccessMask = VK_ACCESS_2_TRANSFER_WRITE_BIT;
        vkCmdPipelineBarrier2(command_, &dep);
        const VkBufferCopy copies[] = {
            {cameraOffset_, cursor_ + jitter_offset, 8},
            {cameraOffset_ + 8, cursor_ + reset_offset, 4},
            {cameraOffset_ + 28, cursor_ + previous_exposure_offset, 4},
        };
        vkCmdCopyBuffer(command_, camera_, buffer_, 3, copies);
        found_ = true;
    }
    barrier.dstStageMask = VK_PIPELINE_STAGE_2_COMPUTE_SHADER_BIT;
    barrier.dstAccessMask = VK_ACCESS_2_UNIFORM_READ_BIT;
    vkCmdPipelineBarrier2(command_, &dep);
    last_.assign(static_cast<uint8_t*>(data), static_cast<uint8_t*>(data) + size);
    lastOffset_ = cursor_;
    cursor_ = aligned(cursor_ + size, alignment_);
    return a;
}
