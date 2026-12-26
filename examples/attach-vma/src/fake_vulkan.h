// The part of Vulkan that VulkanMemoryAllocator and the cache need, on top of the fake GPU of
// `ugv`. There is no driver: each function passes its work on, and keeps only what an image or
// an allocation has to know about itself.
#pragma once

#include "cache.h"

#include <ugv.h>

#include <atomic>

/// How much memory an image needs. A driver works that out by itself. Here the workload says it, in
/// `pNext` of VkImageCreateInfo.
struct ImageSize {
    VkStructureType sType;
    const void* pNext;
    uint64_t bytes;
    uint64_t alignment;
    uint32_t pool;
    /// The driver prefers an allocation of its own.
    bool dedicated;
};
constexpr VkStructureType kImageSizeType = VK_STRUCTURE_TYPE_MAX_ENUM;

/// A device with one memory heap and one memory type for each pool of the workload.
class FakeDevice final : public Queues {
public:
    explicit FakeDevice(const ugv_setup& setup);

    VkInstance instance();
    VkPhysicalDevice physical_device();
    VkDevice device();
    /// What VulkanMemoryAllocator calls instead of a driver.
    static VmaVulkanFunctions functions();
    /// The number that `ugv` has given to the memory.
    static uint64_t heap_of(VkDeviceMemory memory);

    VkResult submit(uint32_t queue, const std::vector<ImageUse>& work) override;
    VkResult clear(uint32_t queue, VkImage image) override;
    VkResult signal(uint32_t queue, uint64_t value) override;
    VkResult wait_for(uint32_t queue, uint32_t other, uint64_t value) override;
    VkResult block(uint32_t queue, uint64_t value) override;
    VkResult completed(uint32_t queue, uint64_t& value) override;

    const ugv_harness* const harness;
    /// The size and alignment of memory are multiples of this.
    const uint64_t unit;
    VkPhysicalDeviceMemoryProperties properties = {};
    /// Allocated bytes in each heap. Several threads can allocate at the same time.
    std::vector<std::atomic<uint64_t>> used;
};
