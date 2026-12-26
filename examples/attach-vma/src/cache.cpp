#include "cache.h"

#include <algorithm>

namespace {

/// Repeats a call for which the driver had no resources at the moment.
template <typename Call> bool persist(Call call) {
    VkResult result = call();
    for (int i = 0; i < 8 && result == VK_ERROR_OUT_OF_HOST_MEMORY; ++i) {
        result = call();
    }
    return result == VK_SUCCESS;
}

} // namespace

TextureCache::TextureCache(VmaAllocator allocator, VmaAllocationCreateFlags strategy, Queues& queues,
                           uint32_t queue_count, CacheEvents& events, Mistake mistake)
    : allocator_(allocator), strategy_(strategy), gpu_(queues), events_(events), mistake_(mistake),
      queues_(queue_count) {}

TextureCache::~TextureCache() {
    std::lock_guard<std::mutex> lock(mutex_);
    for (auto& [id, texture] : textures_) {
        texture.wanted = false;
        texture.pins = 0;
        update(id, texture);
    }
    for (uint32_t q = 0; q < queues_.size(); ++q) {
        signal(q);
        persist([&] { return gpu_.block(q, queues_[q].signaled); });
        queues_[q].reached = queues_[q].submitted;
    }
    for (const auto& [number, image] : images_) {
        image->open = 0; // Lists that are still open will never be submitted.
        retire(image);
    }
    destroy(take_finished());
}

void TextureCache::define(TextureId id, const VkImageCreateInfo& info) {
    forget(id);
    std::lock_guard<std::mutex> lock(mutex_);
    textures_[id] = Texture{info, true, 0, nullptr};
}

void TextureCache::forget(TextureId id) {
    std::lock_guard<std::mutex> lock(mutex_);
    const auto found = textures_.find(id);
    if (found != textures_.end()) {
        // Its image goes when the GPU is done with it.
        found->second.wanted = false;
        found->second.pins = 0;
        update(id, found->second);
        textures_.erase(found);
    }
}

void TextureCache::want(TextureId id, bool wanted) {
    std::lock_guard<std::mutex> lock(mutex_);
    const auto found = textures_.find(id);
    if (found != textures_.end()) {
        found->second.wanted = wanted;
        update(id, found->second);
    }
}

void TextureCache::pin(TextureId id) {
    std::lock_guard<std::mutex> lock(mutex_);
    const auto found = textures_.find(id);
    if (found != textures_.end()) {
        ++found->second.pins;
        update(id, found->second);
    }
}

void TextureCache::unpin(TextureId id) {
    std::lock_guard<std::mutex> lock(mutex_);
    const auto found = textures_.find(id);
    if (found != textures_.end() && found->second.pins > 0) {
        --found->second.pins;
        update(id, found->second);
    }
}

/// Decides whether the image of a texture is dead. A dead one can come back until it is destroyed.
void TextureCache::update(TextureId id, Texture& texture) {
    const bool dead = !texture.wanted && texture.pins == 0;
    if (!texture.image || texture.image->dead == dead) {
        return;
    }
    texture.image->dead = dead;
    VmaAllocationInfo memory = {};
    vmaGetAllocationInfo(allocator_, texture.image->allocation, &memory);
    if (dead) {
        dead_bytes_ += memory.size;
        events_.died(id);
        retire(texture.image);
    } else {
        dead_bytes_ -= memory.size;
        events_.came_back(id);
    }
}

/// The list as it is recorded now. If it was submitted, it was reset since, and what was in it is
/// gone.
TextureCache::Recorded& TextureCache::begin(List list) {
    Recorded& recorded = lists_[list];
    if (recorded.submitted) {
        recorded = Recorded();
    }
    return recorded;
}

void TextureCache::use(List list, TextureId id, Access access) {
    std::lock_guard<std::mutex> lock(mutex_);
    // Before anything can go wrong: the list must not be sent with its old contents.
    Recorded& recorded = begin(list);
    const auto found = textures_.find(id);
    if (found == textures_.end()) {
        return;
    }
    Texture& texture = found->second;
    texture.wanted = true;
    update(id, texture);
    if (!texture.image && !create(id, texture)) {
        return; // The next use tries again.
    }
    ++texture.image->open;
    recorded.uses.emplace_back(texture.image, access);
}

bool TextureCache::create(TextureId id, Texture& texture) {
    VmaAllocationCreateInfo how = {};
    how.usage = VMA_MEMORY_USAGE_AUTO;
    how.flags = strategy_;
    Image image = {};
    image.id = id;
    image.number = ++created_;
    image.used.resize(queues_.size());
    VmaAllocationInfo memory = {};
    const auto attempt = [&] {
        return vmaCreateImage(allocator_, &texture.info, &how, &image.image, &image.allocation,
                              &memory) == VK_SUCCESS;
    };
    if (!attempt()) {
        // There is no memory. Perhaps there is if everything goes that waits for no good reason.
        read_fences();
        destroy(take_finished());
        if (!attempt()) {
            return false;
        }
    }
    texture.image = std::make_shared<Image>(std::move(image));
    images_[created_] = texture.image;
    events_.allocated(id, memory);
    return true;
}

void TextureCache::submit(List list) {
    std::lock_guard<std::mutex> lock(mutex_);
    Recorded& recorded = lists_[list];
    const uint32_t queue = list.first;
    bool sent = wait_for_others(queue, recorded);
    const uint64_t value = ++queues_[queue].submitted;
    std::vector<ImageUse> work;
    std::vector<Image*> overwritten;
    for (const auto& [image, access] : recorded.uses) {
        // Between two submissions a list holds nothing, so the image can be gone.
        if (!sent || image->image == VK_NULL_HANDLE) {
            continue;
        }
        image->used[queue] = value;
        if (!image->filled && access == Access::Overwrite) {
            image->filled = true;
            overwritten.push_back(image.get());
        } else if (!image->filled && access != Access::Barrier) {
            const auto clear = [&, &image = image] { return gpu_.clear(queue, image->image); };
            image->filled = mistake_ == Mistake::NotCleared || persist(clear);
            if (!image->filled) {
                continue; // Better nothing than what an older texture has left.
            }
        }
        work.push_back({image->image, access});
    }
    sent = sent && persist([&] { return gpu_.submit(queue, work); });
    if (!sent) {
        for (Image* image : overwritten) {
            image->filled = false;
        }
    }
    signal(queue);
    if (!recorded.submitted) {
        recorded.submitted = true;
        for (const auto& [image, access] : recorded.uses) {
            if (--image->open == 0) {
                retire(image);
            }
        }
    }
}

/// Lets a queue start after the work of the others that uses the same images. That is more than
/// needed if both only read.
bool TextureCache::wait_for_others(uint32_t queue, const Recorded& recorded) {
    for (uint32_t other = 0; other < queues_.size(); ++other) {
        uint64_t value = 0;
        for (const auto& [image, access] : recorded.uses) {
            value = std::max(value, image->used[other]);
        }
        if (other == queue || value == 0) {
            continue;
        }
        // The signal can be missing if it has failed.
        if (queues_[other].signaled < value && !signal(other)) {
            return false;
        }
        if (!persist([&] { return gpu_.wait_for(queue, other, value); }) &&
            !persist([&] { return gpu_.block(other, value); })) {
            return false;
        }
    }
    return true;
}

/// Signals everything that the queue has got. If that fails, a later call makes good for it.
bool TextureCache::signal(uint32_t queue) {
    Queue& q = queues_[queue];
    if (q.signaled < q.submitted && persist([&] { return gpu_.signal(queue, q.submitted); })) {
        q.signaled = q.submitted;
    }
    return q.signaled == q.submitted;
}

void TextureCache::reset(List list) {
    std::lock_guard<std::mutex> lock(mutex_);
    const auto found = lists_.find(list);
    if (found == lists_.end()) {
        return;
    }
    if (!found->second.submitted) {
        for (const auto& [image, access] : found->second.uses) {
            if (--image->open == 0 && mistake_ != Mistake::ForgottenAfterReset) {
                retire(image);
            }
        }
    }
    lists_.erase(found);
}

/// The queue has done everything that uses the image.
bool TextureCache::is_over(const Image& image, uint32_t queue) const {
    const Queue& q = queues_[queue];
    return image.used[queue] <= (mistake_ == Mistake::FreedAtSubmission ? q.submitted : q.reached);
}

bool TextureCache::in_use(const Image& image) const {
    return !image.dead || image.open > 0;
}

/// Puts an image that nobody uses any more on the list of a queue that is not done with it. After
/// that queue comes the next one, so each image is looked at only a few times.
void TextureCache::retire(const ImageRef& image) {
    if (in_use(*image) || image->listed || image->image == VK_NULL_HANDLE) {
        return;
    }
    image->listed = true;
    for (uint32_t q = 0; q < queues_.size(); ++q) {
        if (!is_over(*image, q)) {
            queues_[q].waiting.emplace(image->used[q], image);
            return;
        }
    }
    ready_.push_back(image);
}

void TextureCache::read_fences() {
    for (uint32_t q = 0; q < queues_.size(); ++q) {
        signal(q);
        uint64_t value = 0;
        if (gpu_.completed(mistake_ == Mistake::WrongFence ? 0 : q, value) == VK_SUCCESS) {
            queues_[q].reached = std::max(queues_[q].reached, value);
        }
    }
}

/// Takes the images off the lists that can be destroyed. From here on, they cannot come back.
TextureCache::Doomed TextureCache::take_finished() {
    Doomed doomed;
    std::vector<ImageRef> look;
    look.swap(ready_);
    for (Queue& q : queues_) {
        const auto end = mistake_ == Mistake::LooksAtAll ? q.waiting.end()
                                                         : q.waiting.upper_bound(q.reached);
        for (auto it = q.waiting.begin(); it != end; ++it) {
            look.push_back(it->second);
        }
        q.waiting.erase(q.waiting.begin(), end);
    }
    looked_at_ += look.size();
    for (const ImageRef& image : look) {
        image->listed = false;
        // It can have come back since it was put on the list.
        if (in_use(*image) && mistake_ != Mistake::FreedAfterComingBack) {
            continue;
        }
        uint32_t busy = 0;
        while (busy < queues_.size() && is_over(*image, busy)) {
            ++busy;
        }
        if (busy < queues_.size()) {
            retire(image);
            continue;
        }
        VmaAllocationInfo memory = {};
        vmaGetAllocationInfo(allocator_, image->allocation, &memory);
        dead_bytes_ -= image->dead ? memory.size : 0;
        doomed.emplace_back(image->image, image->allocation);
        image->image = VK_NULL_HANDLE;
        images_.erase(image->number);
        const auto found = textures_.find(image->id);
        if (found != textures_.end() && found->second.image == image) {
            found->second.image = nullptr;
        }
        events_.freed(image->id, memory);
    }
    return doomed;
}

/// Destroying is slow in real drivers. It needs no lock, as the cache does not know the images any
/// more, and the allocator has a lock of its own.
void TextureCache::destroy(const Doomed& doomed) {
    for (const auto& [image, allocation] : doomed) {
        vmaDestroyImage(allocator_, image, allocation);
    }
}

uint64_t TextureCache::collect() {
    Doomed doomed;
    uint64_t looked_at = 0;
    {
        std::lock_guard<std::mutex> lock(mutex_);
        vmaSetCurrentFrameIndex(allocator_, ++frame_);
        read_fences();
        doomed = take_finished();
        std::swap(looked_at, looked_at_);
    }
    events_.moment("before destroy");
    destroy(doomed);
    return looked_at;
}

TextureCache::Figures TextureCache::figures() {
    std::lock_guard<std::mutex> lock(mutex_);
    VmaBudget budgets[VK_MAX_MEMORY_HEAPS] = {};
    vmaGetHeapBudgets(allocator_, budgets);
    Figures figures = {0, dead_bytes_, 0};
    for (const VmaBudget& budget : budgets) {
        figures.heaps += budget.statistics.blockBytes;
        figures.unused += budget.statistics.blockBytes - budget.statistics.allocationBytes;
    }
    return figures;
}
