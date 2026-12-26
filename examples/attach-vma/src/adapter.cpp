// What has to be written to test the cache with `ugv`: inputs become calls of the cache, and what
// the cache decides becomes reports. The program is a `ugv` of its own, for example:
// attach-vma calibrate

#include "fake_vulkan.h"

#include <algorithm>
#include <cstring>
#include <exception>
#include <iterator>
#include <stdexcept>
#include <string>

namespace {

struct NamedMistake {
    const char* name;
    Mistake mistake;
};

const NamedMistake kMistakes[] = {
    {"freed-at-submission", Mistake::FreedAtSubmission},
    {"wrong-fence", Mistake::WrongFence},
    {"freed-after-coming-back", Mistake::FreedAfterComingBack},
    {"not-cleared", Mistake::NotCleared},
    {"forgotten-after-reset", Mistake::ForgottenAfterReset},
    {"looks-at-all", Mistake::LooksAtAll},
};

Mistake mistake_of(const char* name) {
    if (name == nullptr) {
        return Mistake::None;
    }
    for (const NamedMistake& known : kMistakes) {
        if (std::strcmp(known.name, name) == 0) {
            return known.mistake;
        }
    }
    throw std::runtime_error(std::string("unknown mistake: ") + name);
}

VmaAllocationCreateFlags strategy_of(const char* config) {
    return std::strcmp(config, "min-time") == 0 ? VMA_ALLOCATION_CREATE_STRATEGY_MIN_TIME_BIT
                                                : VMA_ALLOCATION_CREATE_STRATEGY_MIN_MEMORY_BIT;
}

/// One run: a device, the allocator and the cache.
class Adapter final : public CacheEvents {
public:
    explicit Adapter(const ugv_setup& setup)
        : gpu_(setup), allocator_(gpu_, setup.heap_bytes),
          cache_(allocator_.handle, strategy_of(setup.config), gpu_, setup.queues, *this,
                 mistake_of(setup.bug)) {}

    const ugv_harness* harness() const { return gpu_.harness; }

    void input(const ugv_input& input) {
        const List list(input.queue, input.list);
        switch (input.type) {
        case UGV_RESOURCE_CREATED:
            define(input);
            break;
        case UGV_COVERED:
        case UGV_RELEASED:
            cache_.want(input.id, false);
            break;
        case UGV_UNCOVERED:
            cache_.want(input.id, true);
            break;
        case UGV_PINNED:
            cache_.pin(input.id);
            break;
        case UGV_UNPINNED:
            cache_.unpin(input.id);
            break;
        case UGV_WHOLE_UPLOAD:
            cache_.use(list, input.id, Access::Overwrite);
            break;
        case UGV_FIRST_USE:
            cache_.use(list, input.id,
                       input.use == UGV_USE_UPLOAD    ? Access::Write
                       : input.use == UGV_USE_BARRIER ? Access::Barrier
                                                      : Access::Read);
            break;
        case UGV_SUBMITTED:
            cache_.submit(list);
            if (input.list == 0) {
                // The next uses belong to another list, which has no number either.
                cache_.reset(list);
            }
            ugv_point(harness(), "after submit");
            break;
        case UGV_DISCARDED:
            cache_.reset(list);
            break;
        default:
            break; // The cache does not care about addresses.
        }
    }

    void maintain() { ugv_report_step_done(harness(), cache_.collect()); }

    TextureCache::Figures figures() { return cache_.figures(); }

private:
    /// Destroyed after the cache, which needs it until the end.
    struct Allocator {
        Allocator(FakeDevice& gpu, uint64_t block_bytes) {
            const VmaVulkanFunctions functions = FakeDevice::functions();
            VmaDeviceMemoryCallbacks callbacks = {};
            callbacks.pfnAllocate = heap_created;
            callbacks.pfnFree = heap_destroyed;
            callbacks.pUserData = &gpu;
            VmaAllocatorCreateInfo info = {};
            info.flags = VMA_ALLOCATOR_CREATE_EXT_MEMORY_BUDGET_BIT;
            info.instance = gpu.instance();
            info.physicalDevice = gpu.physical_device();
            info.device = gpu.device();
            info.preferredLargeHeapBlockSize = block_bytes;
            info.pDeviceMemoryCallbacks = &callbacks;
            info.pVulkanFunctions = &functions;
            info.vulkanApiVersion = VK_API_VERSION_1_1;
            if (vmaCreateAllocator(&info, &handle) != VK_SUCCESS) {
                throw std::runtime_error("vmaCreateAllocator has failed");
            }
        }
        ~Allocator() { vmaDestroyAllocator(handle); }
        Allocator(const Allocator&) = delete;
        Allocator& operator=(const Allocator&) = delete;

        VmaAllocator handle = nullptr;
    };

    static VKAPI_ATTR void VKAPI_CALL heap_created(VmaAllocator, uint32_t type,
                                                   VkDeviceMemory memory, VkDeviceSize size,
                                                   void* gpu) {
        ugv_report_heap_created(static_cast<FakeDevice*>(gpu)->harness, FakeDevice::heap_of(memory),
                                type, size);
    }

    static VKAPI_ATTR void VKAPI_CALL heap_destroyed(VmaAllocator, uint32_t, VkDeviceMemory memory,
                                                     VkDeviceSize size, void* gpu) {
        ugv_report_heap_destroyed(static_cast<FakeDevice*>(gpu)->harness,
                                  FakeDevice::heap_of(memory), size);
    }

    void define(const ugv_input& input) {
        // An application can use a name again. From here on, nobody reads the old size.
        cache_.forget(input.id);
        if (input.memory == UGV_MEMORY_PAGE_MAPPED) {
            return; // The cache cannot do that, so it never hears of such resources.
        }
        VkImageCreateInfo info = {};
        info.sType = VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO;
        {
            std::lock_guard<std::mutex> lock(mutex_);
            ImageSize& size = sizes_[input.id];
            size.sType = kImageSizeType;
            size.bytes = input.bytes;
            size.alignment = input.alignment;
            size.pool = input.pool;
            size.dedicated = input.memory == UGV_MEMORY_DEDICATED;
            info.pNext = &size;
        }
        info.imageType = VK_IMAGE_TYPE_2D;
        info.format = VK_FORMAT_R8G8B8A8_UNORM; // Nobody looks at it.
        info.extent = {std::max(input.width, 1u), std::max(input.height, 1u),
                       std::max(input.depth, 1u)};
        info.mipLevels = std::max(input.mips, 1u);
        info.arrayLayers = 1;
        info.samples = VK_SAMPLE_COUNT_1_BIT;
        info.usage = VK_IMAGE_USAGE_SAMPLED_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT;
        cache_.define(input.id, info);
    }

    void allocated(TextureId id, const VmaAllocationInfo& memory) override {
        ugv_report_slot_allocated(harness(), id, FakeDevice::heap_of(memory.deviceMemory),
                                  memory.offset, memory.size);
    }
    void freed(TextureId id, const VmaAllocationInfo& memory) override {
        ugv_report_slot_freed(harness(), id, FakeDevice::heap_of(memory.deviceMemory),
                              memory.offset, memory.size);
    }
    void died(TextureId id) override { ugv_report_resource_ended(harness(), id); }
    void came_back(TextureId id) override { ugv_report_resource_revived(harness(), id); }
    void moment(const char* name) override { ugv_point(harness(), name); }

    FakeDevice gpu_;
    Allocator allocator_;
    std::mutex mutex_;
    /// The cache keeps pointers to these.
    std::map<TextureId, ImageSize> sizes_;
    TextureCache cache_;
};

/// No exception may leave the functions that `ugv` calls.
template <typename Body> ugv_status guarded(const ugv_harness* harness, Body body) {
    try {
        body();
        return UGV_OK;
    } catch (const std::exception& e) {
        ugv_fail(harness, e.what());
        return UGV_FAILED;
    }
}

Adapter& of(void* subject) { return *static_cast<Adapter*>(subject); }

extern "C" {

static ugv_status create(void*, const ugv_setup* setup, void** subject) {
    return guarded(setup->harness, [&] { *subject = new Adapter(*setup); });
}

static ugv_status input(void* subject, const ugv_input* input) {
    return guarded(of(subject).harness(), [&] { of(subject).input(*input); });
}

static ugv_status maintain(void* subject) {
    return guarded(of(subject).harness(), [&] { of(subject).maintain(); });
}

static ugv_status memory(void* subject, ugv_memory* memory) {
    return guarded(of(subject).harness(), [&] {
        const TextureCache::Figures figures = of(subject).figures();
        memory->heap_bytes = figures.heaps;
        memory->dead_bytes = figures.dead;
        memory->free_bytes = figures.unused;
    });
}

static ugv_status destroy(void* subject) {
    delete &of(subject);
    return UGV_OK;
}

} // extern "C"

// For each mistake, the rule, the workload and the faults were chosen before the first run.
// README.md says why, and what came out.
const ugv_bug kBugs[] = {
    {"freed-at-submission", 1, 0, "streaming", nullptr, nullptr, 0},
    {"wrong-fence", 1, 0, "shared-queues", "late-fence", nullptr, 0},
    {"freed-after-coming-back", 1, 0, "shared-queues", nullptr, nullptr, 0},
    {"not-cleared", 2, 0, "streaming", nullptr, nullptr, 0},
    {"forgotten-after-reset", 3, 0, "streaming", nullptr, nullptr, 0},
    {"looks-at-all", 5, 0, "streaming", nullptr, nullptr, 0},
};

} // namespace

int main(int argc, char** argv) {
    // How the allocator looks for a place: the best one, or the first one.
    const char* const configs[] = {"min-memory", "min-time"};
    ugv_target target = {};
    target.struct_bytes = sizeof target;
    target.version = UGV_VERSION;
    target.name = "texture cache on VulkanMemoryAllocator";
    target.configs = configs;
    target.config_count = std::size(configs);
    target.bugs = kBugs;
    target.bug_count = std::size(kBugs);
    target.create = create;
    target.input = input;
    target.maintain = maintain;
    target.memory = memory;
    target.destroy = destroy;
    return ugv_main(argc, argv, &target);
}
