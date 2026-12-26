/* Tests C and C++ code that manages GPU memory against the fake GPU of `ugv`.
 *
 * For tests only. Fill a ugv_target with functions of yours, call ugv_main, and link the
 * library `ugv_c`: the result is a `ugv` of your own, with the commands `replay`, `compare`,
 * `calibrate`, `judge` and all others. docs/C.md shows a whole program.
 *
 * Rules for both sides:
 *
 * - Every call but the ones for locks returns a status. A call with a null pointer, a structure of a wrong size, or a
 *   number that this header does not have for a kind or a type returns UGV_INVALID and does
 *   nothing else, and the run fails with a message. Only if `harness` is null is there no run
 *   that could fail.
 * - A call with an unknown queue, pool, heap or placement returns UGV_INVALID and does nothing
 *   else, too, but the run goes on.
 * - All texts are UTF-8. Others are refused like a null pointer, but in the message of ugv_fail
 *   only the wrong bytes are replaced.
 * - Your functions can be called from any thread, `input` and `maintain` also at the same time.
 *   They must not throw, and must not leave with longjmp.
 * - Pointers that a function gets are valid until it returns, but `harness` until `destroy`
 *   returns. All calls may come from any thread.
 * - If a run fails, `destroy` is not called for it. The harness then stays valid until the
 *   process ends, and every call returns UGV_STOPPED. The subject and what it has are leaked,
 *   and AddressSanitizer will say so.
 *
 * MIT OR Apache-2.0, https://github.com/grzegorz2047/Universal-GPU-Verificator */
#ifndef UGV_H
#define UGV_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* The version of this header. The library refuses versions it does not know. */
#define UGV_VERSION 1

typedef uint32_t ugv_status;
enum {
    UGV_OK = 0,
    /* Not enough memory. Trying again later can work. */
    UGV_OUT_OF_MEMORY = 1,
    /* The call failed and had no effect. Trying again can work. */
    UGV_FAILED = 2,
    /* A wait for a value that nobody has signalled yet. */
    UGV_NOT_SIGNALED = 3,
    /* The caller broke the contract, for example with an unknown handle. */
    UGV_INVALID = 4,
    /* The run has failed. Return from your function; the report says why. */
    UGV_STOPPED = 5
};

/* What the code under test talks to during one run. */
typedef struct ugv_harness ugv_harness;

/* ---- The GPU ----
 *
 * Every queue has one fence, a 64-bit number that starts at 0. You choose the values that you
 * signal; they should increase. Queues and pools count from 0. All offsets are multiples of
 * `unit_bytes` in ugv_setup.
 *
 * Injected faults let these fail on purpose: ugv_create_heap, ugv_place, ugv_submit, ugv_signal,
 * ugv_queue_wait and ugv_copy_zeros. The others only fail if they are called in a wrong way, or
 * if the run has failed already. */

/* Creates a heap. Its memory starts out as zeros. Not every real system promises that, and code
 * that relies on it is not blamed here. */
ugv_status ugv_create_heap(const ugv_harness *harness, uint32_t pool, uint64_t bytes,
                           uint64_t *heap);
/* Destroys a heap. Nothing may be placed in it, and no queue may use it. */
ugv_status ugv_destroy_heap(const ugv_harness *harness, uint64_t heap);
/* Creates a resource at a place in a heap. The memory keeps its contents. */
ugv_status ugv_place(const ugv_harness *harness, uint64_t heap, uint64_t offset, uint64_t bytes,
                     uint64_t *placement);
/* Destroys a placed resource. No queue may still use it. */
ugv_status ugv_unplace(const ugv_harness *harness, uint64_t placement);

/* What work does to the memory of a placement. */
enum {
    /* Neither reads nor writes, for example a state change. */
    UGV_TOUCH = 0,
    UGV_READ = 1,
    /* Writes some of it. The rest keeps its contents and may be read later. */
    UGV_WRITE_PART = 2,
    UGV_WRITE_ALL = 3
};

typedef struct ugv_access {
    uint64_t placement;
    uint32_t kind;
    uint32_t reserved; /* 0 */
} ugv_access;

/* Hands work to a queue. It runs after everything the queue already has, and uses the
 * placements in this order. `accesses` can be NULL if `count` is 0. */
ugv_status ugv_submit(const ugv_harness *harness, uint32_t queue, const ugv_access *accesses,
                      size_t count);
/* Lets the queue set its fence to `value` after the work it already has. */
ugv_status ugv_signal(const ugv_harness *harness, uint32_t queue, uint64_t value);
/* Blocks the caller until the fence of `queue` has reached `value`. */
ugv_status ugv_wait(const ugv_harness *harness, uint32_t queue, uint64_t value);
/* Makes later work on `queue` start after the fence of `on` has reached `value`. */
ugv_status ugv_queue_wait(const ugv_harness *harness, uint32_t queue, uint32_t on,
                          uint64_t value);
/* The value that the fence of `queue` has reached. */
ugv_status ugv_completed(const ugv_harness *harness, uint32_t queue, uint64_t *value);
/* Lets the queue overwrite a range of a heap with zeros, in order with its other work. */
ugv_status ugv_copy_zeros(const ugv_harness *harness, uint32_t queue, uint64_t heap,
                          uint64_t offset, uint64_t bytes);
/* How much more memory the pool would give out now. A recording does not have the answers: if
 * your code decides by them, a replay of a live run can differ more from it. */
ugv_status ugv_free_memory(const ugv_harness *harness, uint32_t pool, uint64_t *bytes);

/* ---- The time ---- the only one that the code under test may use, in nanoseconds. */

ugv_status ugv_now(const ugv_harness *harness, uint64_t *now);
ugv_status ugv_sleep_until(const ugv_harness *harness, uint64_t deadline);

/* ---- What the code decides ----
 *
 * Report a decision right after it took effect. All of these are optional: what never comes
 * is not compared, and rules that need it are SKIPPED. docs/FORMAT.md says what each means. */

ugv_status ugv_report_slot_allocated(const ugv_harness *harness, uint64_t resource,
                                     uint64_t heap, uint64_t offset, uint64_t bytes);
ugv_status ugv_report_slot_freed(const ugv_harness *harness, uint64_t resource, uint64_t heap,
                                 uint64_t offset, uint64_t bytes);
ugv_status ugv_report_heap_created(const ugv_harness *harness, uint64_t heap, uint32_t pool,
                                   uint64_t bytes);
ugv_status ugv_report_heap_destroyed(const ugv_harness *harness, uint64_t heap, uint64_t bytes);
ugv_status ugv_report_resource_ended(const ugv_harness *harness, uint64_t resource);
ugv_status ugv_report_resource_revived(const ugv_harness *harness, uint64_t resource);
ugv_status ugv_report_zeroing_issued(const ugv_harness *harness, uint32_t queue, uint64_t heap,
                                     uint64_t offset, uint64_t bytes);
/* A maintenance step ended after looking at this many entries. Rule 5 needs it. */
ugv_status ugv_report_step_done(const ugv_harness *harness, uint64_t examined);
/* `list` is 0 for work without one. */
ugv_status ugv_report_slot_used(const ugv_harness *harness, uint64_t resource, uint32_t queue,
                                uint64_t list, uint64_t heap, uint64_t offset);

/* ---- What the application does ---- */

/* The types of input, with the numbers of docs/FORMAT.md. */
enum {
    UGV_RESOURCE_CREATED = 1, /* id, bytes, and everything from `alignment` on */
    UGV_RANGE_ASSIGNED = 2,   /* id, start, bytes */
    UGV_COVERED = 3,          /* id, by */
    UGV_UNCOVERED = 4,        /* id, by */
    UGV_FIRST_USE = 5,        /* id, queue, use, list */
    UGV_WHOLE_UPLOAD = 6,     /* id, queue, list */
    UGV_PINNED = 7,           /* id */
    UGV_UNPINNED = 8,         /* id */
    UGV_RELEASED = 9,         /* id */
    UGV_SUBMITTED = 10,       /* queue, submission, list */
    UGV_DISCARDED = 14        /* queue, list */
};

/* `use` of UGV_FIRST_USE. */
enum {
    UGV_USE_UPLOAD = 0,  /* writes a part */
    UGV_USE_VIEW = 1,    /* reads */
    UGV_USE_BARRIER = 2, /* neither */
    UGV_USE_COPY = 3     /* reads as the source of a copy */
};

enum { UGV_KIND_TEXTURE = 0, UGV_KIND_BUFFER = 1, UGV_KIND_OTHER = 2 };
enum { UGV_MEMORY_PLACED = 0, UGV_MEMORY_DEDICATED = 1, UGV_MEMORY_PAGE_MAPPED = 2 };

/* Fields that a type does not have are 0. */
typedef struct ugv_input {
    uint32_t struct_bytes;
    uint32_t type;
    uint64_t id;
    uint64_t by;
    uint64_t start;
    uint64_t bytes;
    uint64_t submission;
    uint64_t list; /* 0 if the program does not number its lists */
    uint32_t queue;
    uint32_t use;
    uint64_t alignment;
    uint32_t kind;
    uint32_t other_kind; /* the number of a UGV_KIND_OTHER */
    uint32_t memory;
    uint32_t pool;
    uint32_t width;
    uint32_t height;
    uint32_t depth;
    uint32_t mips;
    uint32_t format;
    uint32_t reserved;
} ugv_input;

/* ---- For threads (optional) ---- */

/* A dangerous moment, for example between submitting and signalling: the harness may run
 * another thread before this returns. Hold no lock that `input` or `maintain` needs. So a step
 * that has such a moment in it cannot be under one lock as a whole, as `records_inputs` wants. */
ugv_status ugv_point(const ugv_harness *harness, const char *name);
/* Records an input in a live run, see `records_inputs`. Call it with the pointer that `input`
 * got, right after taking your lock. */
ugv_status ugv_log_input(const ugv_harness *harness, const ugv_input *input);
/* The same for `maintain`. */
ugv_status ugv_log_maintenance(const ugv_harness *harness);

/* Locks, for the command `explore`. It lets only one thread run at a time and stops it at
 * places like a lock or a call of the functions above, so it has to know who waits for what. If
 * your code announces ALL its locks, also those of libraries that it calls, set
 * `announces_all_locks` in ugv_target. docs/EXPLORE.md says what that means for your reports.
 *
 * These four need no harness: the run is found by the current thread. Outside of `explore` they do
 * nothing. `lock` is its address, `name` is for the report, and `shared` is not 0 for a lock that
 * several threads can have at the same time, like the reading side of a read and write lock.
 *
 *     ugv_lock_wanted(&m, "books", 0);       ugv_lock_trying(&m, "books", 0);
 *     m.lock();                              const bool taken = m.try_lock();
 *     ...                                    ugv_lock_tried(&m, "books", 0, taken);
 *     m.unlock();
 *     ugv_lock_released(&m);
 *
 * If threads wait for each other for good, that is a finding, and they do so until the process
 * ends: ugv_lock_wanted does not return then. */

/* This thread is about to wait for the lock. */
void ugv_lock_wanted(const void *lock, const char *name, int shared);
/* It is about to try to take the lock without waiting. */
void ugv_lock_trying(const void *lock, const char *name, int shared);
/* It has tried. `taken` is not 0 if it has the lock now. */
void ugv_lock_tried(const void *lock, const char *name, int shared, int taken);
/* It has given the lock back. */
void ugv_lock_released(const void *lock);

/* Ends the run with this message, which the report shows. */
ugv_status ugv_fail(const ugv_harness *harness, const char *message);

/* ---- The code under test ---- */

enum { UGV_DEVICE_ONLY = 0, UGV_CPU_VISIBLE = 1, UGV_SHARED = 2 };

typedef struct ugv_pool {
    const char *name;
    uint64_t bytes;
    uint32_t access;
    uint32_t reserved;
} ugv_pool;

/* The system that the workload comes from, and what to build. */
typedef struct ugv_setup {
    uint32_t struct_bytes;
    uint32_t queues;
    const ugv_harness *harness;
    /* One of your configurations, or what the user gave with --config. */
    const char *config;
    /* The name of a mistake to make on purpose, or NULL. */
    const char *bug;
    /* The smallest amount of memory that is managed, and the least alignment. Powers of two. */
    uint64_t unit_bytes;
    uint64_t alignment;
    /* The usual size of a heap that resources share. */
    uint64_t heap_bytes;
    const ugv_pool *pools;
    size_t pool_count;
    /* All settings of the recording as JSON. */
    const char *settings;
} ugv_setup;

/* Memory as your code sees it. */
typedef struct ugv_memory {
    uint32_t struct_bytes;
    uint32_t reserved;
    /* All heaps. */
    uint64_t heap_bytes;
    /* Slots whose resource has ended but which cannot be reused yet. */
    uint64_t dead_bytes;
    /* What belongs to no slot. */
    uint64_t free_bytes;
} ugv_memory;

/* A mistake that your code can make on purpose. `calibrate` checks that it is found. */
typedef struct ugv_bug {
    const char *name;
    /* The number of the rule that has to be named, 1 to 5. */
    uint32_t rule;
    uint32_t reserved;
    /* The workload in which it matters, "streaming" or "shared-queues". Rule 5 has one of its
     * own, so it does not matter there which of them this says. */
    const char *workload;
    /* The faults under which it matters, a name of `replay --faults`, or NULL. */
    const char *faults;
    /* The configurations in which it matters. A count of 0 means all of `configs`. */
    const char *const *configs;
    size_t config_count;
} ugv_bug;

/* Your code. Everything has to stay valid until ugv_main returns. A function that returns
 * anything but UGV_OK ends the run, and the report says so; `destroy` is not called then. A
 * call to the GPU that fails is no reason for that: your code has to cope with it. */
typedef struct ugv_target {
    uint32_t struct_bytes; /* sizeof(ugv_target) */
    uint32_t version;      /* UGV_VERSION */
    /* The name shown in reports. */
    const char *name;
    /* Names of the configurations to check, at least one, the default first. */
    const char *const *configs;
    size_t config_count;
    /* Can be NULL. */
    const ugv_bug *bugs;
    size_t bug_count;

    /* Handed to `accepts` and `create`. */
    void *user;
    /* Returns UGV_OK if `create` understands this configuration. Without it, only those in
     * `configs` can be used. */
    ugv_status (*accepts)(void *user, const char *config);
    /* Builds the code under test and sets `*subject`, which all others get. Several can exist
     * at the same time, in several threads. */
    ugv_status (*create)(void *user, const ugv_setup *setup, void **subject);
    /* The application did something. */
    ugv_status (*input)(void *subject, const ugv_input *input);
    /* One maintenance step: whatever the code does regularly in the background. */
    ugv_status (*maintain)(void *subject);
    /* Fills in the current figures. */
    ugv_status (*memory)(void *subject, ugv_memory *memory);
    /* The application is gone: wait for the GPU, give everything back, and free the subject. */
    ugv_status (*destroy)(void *subject);

    /* Not 0 if your code calls ugv_log_input for every input and ugv_log_maintenance for every
     * step, under its lock. The replay of a live run is then exact. */
    uint32_t records_inputs;
    /* Not 0 if your code announces all its locks, see ugv_lock_wanted. 2 says in addition that
     * each call takes a lock before it does or looks at anything else, for the same input always
     * the same one. `explore` then leaves out orders in which a call could only wait for it. */
    uint32_t announces_all_locks;
} ugv_target;

/* Runs the command line for your code. The result is the exit status: 0 if nothing was found,
 * 1 if a rule was broken or a check failed, 2 if the command could not run. */
int ugv_main(int argc, char **argv, const ugv_target *target);

#ifdef __cplusplus
}
#endif

#endif /* UGV_H */
