// A texture cache on top of VulkanMemoryAllocator, as many renderers have one.
//
// A texture gets memory when a command list first uses it. When the application lets go of it,
// it stays until every queue that used it has passed its fence. If it is wanted again before
// that, it comes back with its contents. Contents that nobody has written are cleared before
// they are read.
//
// It knows nothing of `ugv`. What it needs from outside are two small interfaces. Only its lock is
// one that announces itself.
#pragma once

#include "vma.h"

#include <cstdint>
#include <map>
#include <memory>
#include <utility>
#include <vector>

using TextureId = uint64_t;

/// What recorded work does with a texture.
enum class Access {
    Barrier,   ///< changes its state only
    Read,      ///< reads it
    Write,     ///< writes a part of it
    Overwrite, ///< writes all of it
};

struct ImageUse {
    VkImage image;
    Access access;
};

/// The queues of the device, each with a timeline semaphore. In a program, these are calls of
/// vkQueueSubmit2, vkWaitSemaphores and vkGetSemaphoreCounterValue. A call that returns
/// VK_ERROR_OUT_OF_HOST_MEMORY had no effect and can be repeated.
class Queues {
public:
    virtual ~Queues() = default;
    /// Runs recorded work after everything that the queue already has.
    virtual VkResult submit(uint32_t queue, const std::vector<ImageUse>& work) = 0;
    /// Fills an image with zeros, in order with the other work.
    virtual VkResult clear(uint32_t queue, VkImage image) = 0;
    /// Sets the semaphore of the queue after the work that it already has.
    virtual VkResult signal(uint32_t queue, uint64_t value) = 0;
    /// Lets later work of `queue` wait for the semaphore of `other`.
    virtual VkResult wait_for(uint32_t queue, uint32_t other, uint64_t value) = 0;
    /// Blocks until the semaphore has reached the value.
    virtual VkResult block(uint32_t queue, uint64_t value) = 0;
    virtual VkResult completed(uint32_t queue, uint64_t& value) = 0;
};

/// Hears what the cache decides, for example for a profiler.
class CacheEvents {
public:
    virtual ~CacheEvents() = default;
    virtual void allocated(TextureId id, const VmaAllocationInfo& memory) = 0;
    virtual void freed(TextureId id, const VmaAllocationInfo& memory) = 0;
    virtual void died(TextureId id) = 0;
    virtual void came_back(TextureId id) = 0;
    /// Another thread may do something here. The cache holds no lock.
    virtual void moment(const char* name) = 0;
};

/// Mistakes to make on purpose, to see if a test finds them.
enum class Mistake {
    None,
    FreedAtSubmission,
    WrongFence,
    FreedAfterComingBack,
    NotCleared,
    ForgottenAfterReset,
    LooksAtAll,
};

/// A command list: its queue, and its number.
using List = std::pair<uint32_t, uint64_t>;

/// All functions can be called from any thread.
class TextureCache {
public:
    /// `strategy` is one of VMA_ALLOCATION_CREATE_STRATEGY_….
    TextureCache(VmaAllocator allocator, VmaAllocationCreateFlags strategy, Queues& queues,
                 uint32_t queue_count, CacheEvents& events, Mistake mistake);
    /// Waits for the GPU and destroys everything.
    ~TextureCache();
    TextureCache(const TextureCache&) = delete;
    TextureCache& operator=(const TextureCache&) = delete;

    /// There is a new texture. An older one with this id has nothing to do with it. What `info`
    /// points to must stay until the id is defined again or forgotten.
    void define(TextureId id, const VkImageCreateInfo& info);
    void forget(TextureId id);
    /// The application wants the texture, or does not want it any more.
    void want(TextureId id, bool wanted);
    /// Something outside of the cache refers to the texture. Pins count.
    void pin(TextureId id);
    void unpin(TextureId id);

    /// A use is recorded into a command list. If there is no memory, it is left out.
    void use(List list, TextureId id, Access access);
    /// Submits a command list, for the first time or once more.
    void submit(List list);
    /// A command list was reset. It will not be submitted, or not again.
    void reset(List list);

    /// Destroys what the GPU is done with. For once per frame. Returns how many textures it
    /// looked at.
    uint64_t collect();

    struct Figures {
        uint64_t heaps, dead, unused;
    };
    Figures figures();

private:
    /// A texture that has memory.
    struct Image {
        TextureId id;
        uint64_t number;
        /// Null once it is destroyed.
        VkImage image;
        VmaAllocation allocation;
        /// For each queue, the value of its semaphore after the last use.
        std::vector<uint64_t> used;
        /// How many uses are recorded and not submitted.
        uint32_t open;
        /// Holds what belongs there, not what an older texture has left.
        bool filled;
        /// Nobody wants it any more.
        bool dead;
        /// Waits to be destroyed. It is in `waiting` or `ready`.
        bool listed;
    };
    using ImageRef = std::shared_ptr<Image>;

    struct Texture {
        VkImageCreateInfo info;
        bool wanted;
        uint32_t pins;
        ImageRef image;
    };

    struct Recorded {
        std::vector<std::pair<ImageRef, Access>> uses;
        bool submitted = false;
    };

    struct Queue {
        /// The value that the last work has, that was signalled last, and that was reached.
        uint64_t submitted = 0, signaled = 0, reached = 0;
        /// Dead images by the value that they wait for.
        std::multimap<uint64_t, ImageRef> waiting;
    };

    using Doomed = std::vector<std::pair<VkImage, VmaAllocation>>;

    Recorded& begin(List list);
    bool create(TextureId id, Texture& texture);
    void update(TextureId id, Texture& texture);
    void retire(const ImageRef& image);
    bool is_over(const Image& image, uint32_t queue) const;
    bool in_use(const Image& image) const;
    bool signal(uint32_t queue);
    bool wait_for_others(uint32_t queue, const Recorded& recorded);
    void read_fences();
    Doomed take_finished();
    void destroy(const Doomed& doomed);

    Mutex mutex_{"cache"};
    const VmaAllocator allocator_;
    const VmaAllocationCreateFlags strategy_;
    Queues& gpu_;
    CacheEvents& events_;
    const Mistake mistake_;
    std::vector<Queue> queues_;
    std::map<TextureId, Texture> textures_;
    /// All that exist, by number. There can be several for one id, of which one is not dead.
    std::map<uint64_t, ImageRef> images_;
    uint64_t created_ = 0;
    /// Lists that were not reset, because they can be submitted again.
    std::map<List, Recorded> lists_;
    /// Dead images that no queue uses.
    std::vector<ImageRef> ready_;
    uint64_t dead_bytes_ = 0;
    uint64_t looked_at_ = 0;
    uint32_t frame_ = 0;
};
