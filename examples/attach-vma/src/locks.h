// Locks that announce themselves. With them, `ugv explore` can stop a thread at each lock, also at
// those inside VulkanMemoryAllocator. Outside of a test, the four functions of `ugv.h` have to
// stay out, and nothing but the standard locks remains.
#pragma once

#include <ugv.h>

#include <mutex>
#include <shared_mutex>

/// Like std::mutex, so it works with std::lock_guard.
class Mutex {
public:
    explicit Mutex(const char* name = "allocator") : name_(name) {}
    void lock() {
        ugv_lock_wanted(this, name_, 0);
        mutex_.lock();
    }
    bool try_lock() {
        ugv_lock_trying(this, name_, 0);
        const bool taken = mutex_.try_lock();
        ugv_lock_tried(this, name_, 0, taken);
        return taken;
    }
    void unlock() {
        mutex_.unlock();
        ugv_lock_released(this);
    }

    // The names that the allocator uses.
    void Lock() { lock(); }
    bool TryLock() { return try_lock(); }
    void Unlock() { unlock(); }

private:
    std::mutex mutex_;
    const char* const name_;
};

/// What the allocator needs in place of its lock for readers and writers.
class RWMutex {
public:
    void LockRead() {
        ugv_lock_wanted(this, kName, 1);
        mutex_.lock_shared();
    }
    bool TryLockRead() {
        ugv_lock_trying(this, kName, 1);
        const bool taken = mutex_.try_lock_shared();
        ugv_lock_tried(this, kName, 1, taken);
        return taken;
    }
    void UnlockRead() {
        mutex_.unlock_shared();
        ugv_lock_released(this);
    }
    void LockWrite() {
        ugv_lock_wanted(this, kName, 0);
        mutex_.lock();
    }
    bool TryLockWrite() {
        ugv_lock_trying(this, kName, 0);
        const bool taken = mutex_.try_lock();
        ugv_lock_tried(this, kName, 0, taken);
        return taken;
    }
    void UnlockWrite() {
        mutex_.unlock();
        ugv_lock_released(this);
    }

private:
    static constexpr const char* kName = "allocator";
    std::shared_mutex mutex_;
};
