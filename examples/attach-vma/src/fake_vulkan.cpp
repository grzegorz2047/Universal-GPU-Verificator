#include "fake_vulkan.h"

#include <algorithm>
#include <stdexcept>

namespace {

/// Behind a VkDeviceMemory.
struct Memory {
    uint64_t heap, bytes;
    uint32_t pool;
};

/// Behind a VkImage.
struct Image {
    ImageSize size;
    /// Where it was bound.
    uint64_t heap, offset, placement;
};

FakeDevice& of(VkDevice device) { return *reinterpret_cast<FakeDevice*>(device); }
FakeDevice& of(VkPhysicalDevice device) { return *reinterpret_cast<FakeDevice*>(device); }
Memory* of(VkDeviceMemory memory) { return reinterpret_cast<Memory*>(memory); }
Image* of(VkImage image) { return reinterpret_cast<Image*>(image); }

VkResult to_vulkan(ugv_status status) {
    switch (status) {
    case UGV_OK:
        return VK_SUCCESS;
    case UGV_OUT_OF_MEMORY:
        return VK_ERROR_OUT_OF_DEVICE_MEMORY;
    case UGV_FAILED:
        // The error of Vulkan after which everything is as it was before the call.
        return VK_ERROR_OUT_OF_HOST_MEMORY;
    case UGV_NOT_SIGNALED:
        return VK_NOT_READY;
    default:
        // The run has failed, and the report says why.
        return VK_ERROR_DEVICE_LOST;
    }
}

// ---- What VulkanMemoryAllocator calls ----

VKAPI_ATTR void VKAPI_CALL get_properties(VkPhysicalDevice, VkPhysicalDeviceProperties* out) {
    *out = {};
    out->apiVersion = VK_API_VERSION_1_1;
    out->deviceType = VK_PHYSICAL_DEVICE_TYPE_OTHER;
    out->limits.maxMemoryAllocationCount = 4096;
    out->limits.bufferImageGranularity = 1;
    out->limits.nonCoherentAtomSize = 1;
}

VKAPI_ATTR void VKAPI_CALL get_memory_properties(VkPhysicalDevice device,
                                                 VkPhysicalDeviceMemoryProperties* out) {
    *out = of(device).properties;
}

/// With VK_EXT_memory_budget: a pool that gives out no memory now has a budget as large as what is
/// used already.
VKAPI_ATTR void VKAPI_CALL get_memory_properties_2(VkPhysicalDevice device,
                                                   VkPhysicalDeviceMemoryProperties2* out) {
    const FakeDevice& gpu = of(device);
    out->memoryProperties = gpu.properties;
    for (auto* next = static_cast<VkBaseOutStructure*>(out->pNext); next; next = next->pNext) {
        if (next->sType != VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_MEMORY_BUDGET_PROPERTIES_EXT) {
            continue;
        }
        auto& budget = *reinterpret_cast<VkPhysicalDeviceMemoryBudgetPropertiesEXT*>(next);
        for (uint32_t pool = 0; pool < gpu.properties.memoryHeapCount; ++pool) {
            uint64_t left = 0;
            ugv_free_memory(gpu.harness, pool, &left);
            const uint64_t used = gpu.used[pool];
            budget.heapUsage[pool] = used;
            budget.heapBudget[pool] = used + left;
        }
    }
}

VKAPI_ATTR VkResult VKAPI_CALL allocate_memory(VkDevice device, const VkMemoryAllocateInfo* info,
                                               const VkAllocationCallbacks*, VkDeviceMemory* out) {
    FakeDevice& gpu = of(device);
    uint64_t heap = 0;
    // Pools, heaps and memory types have the same numbers.
    const uint32_t pool = info->memoryTypeIndex;
    const ugv_status status = ugv_create_heap(gpu.harness, pool, info->allocationSize, &heap);
    if (status == UGV_OK) {
        gpu.used[pool] += info->allocationSize;
        *out = reinterpret_cast<VkDeviceMemory>(new Memory{heap, info->allocationSize, pool});
    }
    return to_vulkan(status);
}

VKAPI_ATTR void VKAPI_CALL free_memory(VkDevice device, VkDeviceMemory memory,
                                       const VkAllocationCallbacks*) {
    if (memory != VK_NULL_HANDLE) {
        ugv_destroy_heap(of(device).harness, of(memory)->heap);
        of(device).used[of(memory)->pool] -= of(memory)->bytes;
        delete of(memory);
    }
}

VKAPI_ATTR VkResult VKAPI_CALL create_image(VkDevice, const VkImageCreateInfo* info,
                                            const VkAllocationCallbacks*, VkImage* out) {
    const auto* size = static_cast<const ImageSize*>(info->pNext);
    if (size == nullptr || size->sType != kImageSizeType) {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    *out = reinterpret_cast<VkImage>(new Image{*size, 0, 0, 0});
    return VK_SUCCESS;
}

VKAPI_ATTR void VKAPI_CALL destroy_image(VkDevice device, VkImage image,
                                         const VkAllocationCallbacks*) {
    if (image != VK_NULL_HANDLE) {
        if (of(image)->placement != 0) {
            ugv_unplace(of(device).harness, of(image)->placement);
        }
        delete of(image);
    }
}

VKAPI_ATTR void VKAPI_CALL get_image_requirements(VkDevice device, VkImage image,
                                                  VkMemoryRequirements* out) {
    // The fake GPU keeps books of whole units, so everything begins and ends with one.
    const uint64_t unit = of(device).unit;
    const ImageSize& size = of(image)->size;
    out->size = (size.bytes + unit - 1) / unit * unit;
    out->alignment = std::max(size.alignment, unit);
    out->memoryTypeBits = 1u << size.pool;
}

VKAPI_ATTR void VKAPI_CALL get_image_requirements_2(VkDevice device,
                                                    const VkImageMemoryRequirementsInfo2* info,
                                                    VkMemoryRequirements2* out) {
    get_image_requirements(device, info->image, &out->memoryRequirements);
    for (auto* next = static_cast<VkBaseOutStructure*>(out->pNext); next; next = next->pNext) {
        if (next->sType == VK_STRUCTURE_TYPE_MEMORY_DEDICATED_REQUIREMENTS) {
            auto& dedicated = *reinterpret_cast<VkMemoryDedicatedRequirements*>(next);
            dedicated.prefersDedicatedAllocation = of(info->image)->size.dedicated;
            dedicated.requiresDedicatedAllocation = VK_FALSE;
        }
    }
}

VKAPI_ATTR VkResult VKAPI_CALL bind_image(VkDevice device, VkImage image, VkDeviceMemory memory,
                                          VkDeviceSize offset) {
    Image& bound = *of(image);
    VkMemoryRequirements needs = {};
    get_image_requirements(device, image, &needs);
    bound.heap = of(memory)->heap;
    bound.offset = offset;
    return to_vulkan(
        ugv_place(of(device).harness, bound.heap, offset, needs.size, &bound.placement));
}

// The allocator wants all of these to exist. The cache has no buffers and never maps memory, so
// none is called.

VKAPI_ATTR VkResult VKAPI_CALL bind_image_2(VkDevice, uint32_t, const VkBindImageMemoryInfo*) {
    return VK_ERROR_FEATURE_NOT_PRESENT;
}
VKAPI_ATTR VkResult VKAPI_CALL map(VkDevice, VkDeviceMemory, VkDeviceSize, VkDeviceSize,
                                   VkMemoryMapFlags, void**) {
    return VK_ERROR_MEMORY_MAP_FAILED;
}
VKAPI_ATTR void VKAPI_CALL unmap(VkDevice, VkDeviceMemory) {}
VKAPI_ATTR VkResult VKAPI_CALL sync_mapped(VkDevice, uint32_t, const VkMappedMemoryRange*) {
    return VK_ERROR_MEMORY_MAP_FAILED;
}
VKAPI_ATTR VkResult VKAPI_CALL create_buffer(VkDevice, const VkBufferCreateInfo*,
                                             const VkAllocationCallbacks*, VkBuffer*) {
    return VK_ERROR_FEATURE_NOT_PRESENT;
}
VKAPI_ATTR void VKAPI_CALL destroy_buffer(VkDevice, VkBuffer, const VkAllocationCallbacks*) {}
VKAPI_ATTR void VKAPI_CALL get_buffer_requirements(VkDevice, VkBuffer, VkMemoryRequirements*) {}
VKAPI_ATTR void VKAPI_CALL get_buffer_requirements_2(VkDevice,
                                                     const VkBufferMemoryRequirementsInfo2*,
                                                     VkMemoryRequirements2*) {}
VKAPI_ATTR VkResult VKAPI_CALL bind_buffer(VkDevice, VkBuffer, VkDeviceMemory, VkDeviceSize) {
    return VK_ERROR_FEATURE_NOT_PRESENT;
}
VKAPI_ATTR VkResult VKAPI_CALL bind_buffer_2(VkDevice, uint32_t, const VkBindBufferMemoryInfo*) {
    return VK_ERROR_FEATURE_NOT_PRESENT;
}
VKAPI_ATTR void VKAPI_CALL copy_buffer(VkCommandBuffer, VkBuffer, VkBuffer, uint32_t,
                                       const VkBufferCopy*) {}

} // namespace

FakeDevice::FakeDevice(const ugv_setup& setup)
    : harness(setup.harness), unit(std::max(setup.unit_bytes, setup.alignment)), used(setup.pool_count) {
    if (setup.pool_count > VK_MAX_MEMORY_HEAPS) {
        throw std::runtime_error("Vulkan has no more than 16 memory heaps");
    }
    for (auto& bytes : used) {
        bytes = 0;
    }
    properties.memoryHeapCount = static_cast<uint32_t>(setup.pool_count);
    properties.memoryTypeCount = properties.memoryHeapCount;
    for (uint32_t i = 0; i < properties.memoryHeapCount; ++i) {
        const uint32_t access = setup.pools[i].access;
        VkMemoryPropertyFlags flags = 0;
        if (access != UGV_CPU_VISIBLE) {
            flags |= VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT;
            properties.memoryHeaps[i].flags = VK_MEMORY_HEAP_DEVICE_LOCAL_BIT;
        }
        if (access != UGV_DEVICE_ONLY) {
            flags |= VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT;
        }
        properties.memoryHeaps[i].size = setup.pools[i].bytes;
        properties.memoryTypes[i].heapIndex = i;
        properties.memoryTypes[i].propertyFlags = flags;
    }
}

/// No function here takes it, but the allocator wants one.
VkInstance FakeDevice::instance() { return reinterpret_cast<VkInstance>(this); }

VkPhysicalDevice FakeDevice::physical_device() { return reinterpret_cast<VkPhysicalDevice>(this); }

VkDevice FakeDevice::device() { return reinterpret_cast<VkDevice>(this); }

VmaVulkanFunctions FakeDevice::functions() {
    VmaVulkanFunctions f = {};
    f.vkGetPhysicalDeviceProperties = get_properties;
    f.vkGetPhysicalDeviceMemoryProperties = get_memory_properties;
    f.vkGetPhysicalDeviceMemoryProperties2KHR = get_memory_properties_2;
    f.vkAllocateMemory = allocate_memory;
    f.vkFreeMemory = free_memory;
    f.vkCreateImage = create_image;
    f.vkDestroyImage = destroy_image;
    f.vkGetImageMemoryRequirements = get_image_requirements;
    f.vkGetImageMemoryRequirements2KHR = get_image_requirements_2;
    f.vkBindImageMemory = bind_image;
    f.vkBindImageMemory2KHR = bind_image_2;
    f.vkMapMemory = map;
    f.vkUnmapMemory = unmap;
    f.vkFlushMappedMemoryRanges = sync_mapped;
    f.vkInvalidateMappedMemoryRanges = sync_mapped;
    f.vkCreateBuffer = create_buffer;
    f.vkDestroyBuffer = destroy_buffer;
    f.vkGetBufferMemoryRequirements = get_buffer_requirements;
    f.vkGetBufferMemoryRequirements2KHR = get_buffer_requirements_2;
    f.vkBindBufferMemory = bind_buffer;
    f.vkBindBufferMemory2KHR = bind_buffer_2;
    f.vkCmdCopyBuffer = copy_buffer;
    return f;
}

uint64_t FakeDevice::heap_of(VkDeviceMemory memory) { return of(memory)->heap; }

// ---- What the cache calls ----

VkResult FakeDevice::submit(uint32_t queue, const std::vector<ImageUse>& work) {
    std::vector<ugv_access> accesses;
    for (const ImageUse& use : work) {
        uint32_t kind = UGV_TOUCH;
        switch (use.access) {
        case Access::Barrier:
            break;
        case Access::Read:
            kind = UGV_READ;
            break;
        case Access::Write:
            kind = UGV_WRITE_PART;
            break;
        case Access::Overwrite:
            kind = UGV_WRITE_ALL;
            break;
        }
        accesses.push_back({of(use.image)->placement, kind, 0});
    }
    return to_vulkan(ugv_submit(harness, queue, accesses.data(), accesses.size()));
}

VkResult FakeDevice::clear(uint32_t queue, VkImage image) {
    const Image& i = *of(image);
    VkMemoryRequirements needs = {};
    get_image_requirements(device(), image, &needs);
    const ugv_status status = ugv_copy_zeros(harness, queue, i.heap, i.offset, needs.size);
    if (status == UGV_OK) {
        ugv_report_zeroing_issued(harness, queue, i.heap, i.offset, needs.size);
    }
    return to_vulkan(status);
}

VkResult FakeDevice::signal(uint32_t queue, uint64_t value) {
    return to_vulkan(ugv_signal(harness, queue, value));
}

VkResult FakeDevice::wait_for(uint32_t queue, uint32_t other, uint64_t value) {
    return to_vulkan(ugv_queue_wait(harness, queue, other, value));
}

VkResult FakeDevice::block(uint32_t queue, uint64_t value) {
    return to_vulkan(ugv_wait(harness, queue, value));
}

VkResult FakeDevice::completed(uint32_t queue, uint64_t& value) {
    return to_vulkan(ugv_completed(harness, queue, &value));
}
