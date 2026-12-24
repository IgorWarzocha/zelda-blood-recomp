// AMD's Vulkan Memory Allocator behind a flat C interface.
// Handles cross as 64-bit integers, like every other Vulkan call from Blood.
#include <cstdint>
#include <vulkan/vulkan.h>
#define VMA_STATIC_VULKAN_FUNCTIONS 1
#define VMA_DYNAMIC_VULKAN_FUNCTIONS 0
#define VMA_IMPLEMENTATION
#include "vk_mem_alloc.h"

struct ZvmaPlacement {
    uint32_t flags;
    uint32_t required;
    uint32_t preferred;
    uint32_t type_bits;
};

struct ZvmaMemory {
    uint64_t allocation;
    uint64_t memory;
    uint64_t offset;
    uint64_t size;
    uint64_t mapped;
    uint32_t type;
    uint32_t flags;
};

static VmaAllocator allocator_of(uint64_t a) { return reinterpret_cast<VmaAllocator>(a); }

static VmaAllocationCreateInfo placement_of(const ZvmaPlacement *p) {
    VmaAllocationCreateInfo out = {};
    out.flags = p->flags;
    out.usage = VMA_MEMORY_USAGE_UNKNOWN;
    out.requiredFlags = p->required;
    out.preferredFlags = p->preferred;
    out.memoryTypeBits = p->type_bits;
    return out;
}

static void describe(VmaAllocator a, VmaAllocation allocation, const VmaAllocationInfo &info, ZvmaMemory *out) {
    VkMemoryPropertyFlags flags = 0;
    vmaGetMemoryTypeProperties(a, info.memoryType, &flags);
    out->allocation = reinterpret_cast<uint64_t>(allocation);
    out->memory = reinterpret_cast<uint64_t>(info.deviceMemory);
    out->offset = info.offset;
    out->size = info.size;
    out->mapped = reinterpret_cast<uint64_t>(info.pMappedData);
    out->type = info.memoryType;
    out->flags = flags;
}

extern "C" {

int32_t zvma_create(uint64_t instance, uint64_t physical, uint64_t device, uint32_t api_version, uint32_t flags, uint64_t *out) {
    VmaAllocatorCreateInfo info = {};
    info.flags = flags;
    info.instance = reinterpret_cast<VkInstance>(instance);
    info.physicalDevice = reinterpret_cast<VkPhysicalDevice>(physical);
    info.device = reinterpret_cast<VkDevice>(device);
    info.vulkanApiVersion = api_version;
    VmaAllocator allocator = nullptr;
    VkResult result = vmaCreateAllocator(&info, &allocator);
    *out = reinterpret_cast<uint64_t>(allocator);
    return result;
}

void zvma_destroy(uint64_t allocator) { vmaDestroyAllocator(allocator_of(allocator)); }

int32_t zvma_allocate_buffer(uint64_t allocator, uint64_t buffer, const ZvmaPlacement *placement, ZvmaMemory *out) {
    VmaAllocationCreateInfo info = placement_of(placement);
    VmaAllocation allocation = nullptr;
    VmaAllocationInfo found = {};
    VkResult result = vmaAllocateMemoryForBuffer(allocator_of(allocator), reinterpret_cast<VkBuffer>(buffer), &info, &allocation, &found);
    if (result == VK_SUCCESS) describe(allocator_of(allocator), allocation, found, out);
    return result;
}

int32_t zvma_allocate_image(uint64_t allocator, uint64_t image, const ZvmaPlacement *placement, ZvmaMemory *out) {
    VmaAllocationCreateInfo info = placement_of(placement);
    VmaAllocation allocation = nullptr;
    VmaAllocationInfo found = {};
    VkResult result = vmaAllocateMemoryForImage(allocator_of(allocator), reinterpret_cast<VkImage>(image), &info, &allocation, &found);
    if (result == VK_SUCCESS) describe(allocator_of(allocator), allocation, found, out);
    return result;
}

int32_t zvma_create_buffer(uint64_t allocator, uint64_t create_info, const ZvmaPlacement *placement, uint64_t alignment, uint64_t *buffer, ZvmaMemory *out) {
    VmaAllocationCreateInfo info = placement_of(placement);
    VmaAllocation allocation = nullptr;
    VmaAllocationInfo found = {};
    VkBuffer raw = VK_NULL_HANDLE;
    VkResult result = vmaCreateBufferWithAlignment(allocator_of(allocator), reinterpret_cast<const VkBufferCreateInfo *>(create_info), &info, alignment, &raw, &allocation, &found);
    *buffer = reinterpret_cast<uint64_t>(raw);
    if (result == VK_SUCCESS) describe(allocator_of(allocator), allocation, found, out);
    return result;
}

int32_t zvma_bind_buffer(uint64_t allocator, uint64_t allocation, uint64_t buffer) {
    return vmaBindBufferMemory(allocator_of(allocator), reinterpret_cast<VmaAllocation>(allocation), reinterpret_cast<VkBuffer>(buffer));
}

int32_t zvma_bind_image(uint64_t allocator, uint64_t allocation, uint64_t image) {
    return vmaBindImageMemory(allocator_of(allocator), reinterpret_cast<VmaAllocation>(allocation), reinterpret_cast<VkImage>(image));
}

void zvma_free(uint64_t allocator, uint64_t allocation) {
    vmaFreeMemory(allocator_of(allocator), reinterpret_cast<VmaAllocation>(allocation));
}

/// Usage and budget of the card's own memory for this process.
void zvma_budget(uint64_t allocator, uint64_t *usage, uint64_t *budget) {
    VmaBudget heaps[VK_MAX_MEMORY_HEAPS] = {};
    vmaGetHeapBudgets(allocator_of(allocator), heaps);
    const VkPhysicalDeviceMemoryProperties *memory = nullptr;
    vmaGetMemoryProperties(allocator_of(allocator), &memory);
    *usage = 0;
    *budget = 0;
    for (uint32_t i = 0; i < memory->memoryHeapCount; i++) {
        if (memory->memoryHeaps[i].flags & VK_MEMORY_HEAP_DEVICE_LOCAL_BIT) {
            *usage += heaps[i].usage;
            *budget += heaps[i].budget;
        }
    }
}

}
