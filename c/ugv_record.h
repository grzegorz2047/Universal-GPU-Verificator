/* Records what a program does with GPU memory, for `ugv judge` and `ugv replay`.
 *
 * Copy ugv_record.h and ugv_record.c into your project. They need a C11 or C++11 compiler
 * and nothing of the system: no malloc, no files, no threads, no global state. The caller
 * supplies the memory, a function that writes bytes, and the time.
 *
 * docs/FORMAT.md describes the records and what to put into the settings, docs/C.md shows a
 * whole program. With UGV_RECORD_OFF defined, all calls do nothing and cost nothing.
 *
 * Which calls may run at the same time:
 *
 * - ugv_record_...: from any number of threads, also during ugv_recorder_flush. They never
 *   wait and never call anything but `now`. If the queue is full, the record is dropped
 *   and counted.
 * - ugv_recorder_flush: from any thread. If another thread is just flushing, it returns
 *   UGV_RECORD_BUSY at once and does nothing.
 * - ugv_recorder_close: when no other thread uses the recorder any more. After that, records
 *   are counted as dropped, and the memory can be used for something else as soon as nobody
 *   calls anything here.
 *
 * MIT OR Apache-2.0, https://github.com/grzegorz2047/Universal-GPU-Verificator */
#ifndef UGV_RECORD_H
#define UGV_RECORD_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef enum ugv_record_status {
    UGV_RECORD_OK = 0,
    /* A null pointer, too little memory, or settings that do not begin with `{`. */
    UGV_RECORD_INVALID = 1,
    /* `write` failed. The recording ends there: all later calls return this, too, later
     * records count as dropped, and so does what was in the queue. What was written before
     * can be read. */
    UGV_RECORD_WRITE_FAILED = 2,
    /* Another thread is flushing. */
    UGV_RECORD_BUSY = 3,
    /* The recorder is closed. */
    UGV_RECORD_CLOSED = 4
} ugv_record_status;

typedef struct ugv_recorder ugv_recorder;

/* The least memory of a recorder. 2 MiB hold 16,384 records, 72 bytes for each and always a
 * power of two of them. */
#define UGV_RECORDER_MIN_BYTES 8192

/* Set what you do not need to 0. */
typedef struct ugv_recorder_config {
    /* For the recorder and its queue, until ugv_recorder_close has returned. Any alignment. */
    void *memory;
    size_t memory_bytes;
    /* The settings of the recording as JSON text, or NULL for the defaults. Read only by
     * ugv_recorder_open, which only copies them: a mistake in them shows when the recording
     * is read, and then all of it is refused. So try yours once with `ugv judge`. Example:
     * {"ugv":1,"contains":["allocations","submissions","fences"]} */
    const char *settings;
    /* Writes all bytes and returns 0, or anything else if it failed. Called by
     * ugv_recorder_open, _flush and _close, never by two threads at once, with at most 4096
     * bytes. */
    int (*write)(void *user, const void *bytes, size_t count);
    /* The time in nanoseconds since the recording began, for records with UGV_RECORD_NOW.
     * Called by the threads that record. Can be NULL if you never use UGV_RECORD_NOW: without
     * it, such records are dropped. */
    uint64_t (*now)(void *user);
    /* Handed to both functions. */
    void *user;
} ugv_recorder_config;

/* The time of a record: asks `now`. */
#define UGV_RECORD_NOW UINT64_MAX

/* What a resource is. Set what you do not know to 0; only `bytes` is needed. */
typedef enum ugv_record_kind {
    UGV_RECORD_TEXTURE = 0,
    UGV_RECORD_BUFFER = 1,
    /* Something else: `other_kind` says what. */
    UGV_RECORD_OTHER = 2
} ugv_record_kind;

typedef enum ugv_record_memory {
    /* In a heap with others. */
    UGV_RECORD_PLACED = 0,
    /* In a heap of its own. */
    UGV_RECORD_DEDICATED = 1,
    UGV_RECORD_PAGE_MAPPED = 2
} ugv_record_memory;

typedef struct ugv_record_desc {
    uint64_t bytes;
    /* A power of two, or 0 for none. Other numbers are rounded up. */
    uint64_t alignment;
    ugv_record_kind kind;
    ugv_record_memory memory;
    uint32_t other_kind;
    uint32_t pool;
    uint32_t width;
    uint32_t height;
    /* Or the number of layers. */
    uint32_t depth;
    uint32_t format;
    uint8_t mips;
} ugv_record_desc;

/* How a command list uses a resource. */
typedef enum ugv_record_use {
    /* Writes a part. The rest keeps its contents. */
    UGV_RECORD_UPLOAD = 0,
    /* Reads. */
    UGV_RECORD_VIEW = 1,
    /* Neither reads nor writes. */
    UGV_RECORD_BARRIER = 2,
    /* Reads as the source of a copy. */
    UGV_RECORD_COPY = 3
} ugv_record_use;

#ifndef UGV_RECORD_OFF

/* Makes a recorder in the memory of `config` and writes the beginning of the recording. */
ugv_record_status ugv_recorder_open(ugv_recorder **recorder, const ugv_recorder_config *config);

/* Writes what is in the queue. Call it often enough that the queue does not fill up, for
 * example once per frame or from a thread of its own. If a thread is just putting a record
 * into the queue, that one and all after it stay for the next time. Everything up to the
 * last flush can be read, even if the program ends without ugv_recorder_close. */
ugv_record_status ugv_recorder_flush(ugv_recorder *recorder);

/* Writes the rest and the end of the recording. */
ugv_record_status ugv_recorder_close(ugv_recorder *recorder);

/* How many records were lost so far: the queue was full, the call was wrong, or the recorder
 * had ended. After a failed write, this includes all that `write` did not take, of which a few
 * can be in the file after all. */
uint64_t ugv_recorder_dropped(const ugv_recorder *recorder);

/* One function for each record type of docs/FORMAT.md. `t` is the time in nanoseconds since
 * the recording began, or UGV_RECORD_NOW. `list` is 0 if the program does not number its
 * command lists. If `recorder` is NULL, they do nothing.
 *
 * One record with an impossible value would make the whole recording unreadable. So such a record
 * is dropped and counted: an unknown `kind` or `memory`, a `desc` or `data` that is NULL, a slot
 * of 0 bytes, a range that ends beyond 64 bits, a queue above 1023, a type of your own below
 * 32768. A `pool` that the settings do not have cannot be noticed here.
 *
 * What the application and the GPU do: */
void ugv_record_resource_created(ugv_recorder *recorder, uint64_t t, uint64_t id,
                                 const ugv_record_desc *desc);
void ugv_record_range_assigned(ugv_recorder *recorder, uint64_t t, uint64_t id, uint64_t start,
                               uint64_t bytes);
void ugv_record_covered(ugv_recorder *recorder, uint64_t t, uint64_t id, uint64_t by);
void ugv_record_uncovered(ugv_recorder *recorder, uint64_t t, uint64_t id, uint64_t by);
void ugv_record_first_use(ugv_recorder *recorder, uint64_t t, uint64_t id, uint32_t queue,
                          ugv_record_use kind, uint64_t list);
void ugv_record_whole_upload(ugv_recorder *recorder, uint64_t t, uint64_t id, uint32_t queue,
                             uint64_t list);
void ugv_record_pinned(ugv_recorder *recorder, uint64_t t, uint64_t id);
void ugv_record_unpinned(ugv_recorder *recorder, uint64_t t, uint64_t id);
void ugv_record_released(ugv_recorder *recorder, uint64_t t, uint64_t id);
void ugv_record_submitted(ugv_recorder *recorder, uint64_t t, uint32_t queue,
                          uint64_t submission, uint64_t list);
void ugv_record_fence_completed(ugv_recorder *recorder, uint64_t t, uint32_t queue,
                                uint64_t submission, uint64_t delay_ns);
void ugv_record_out_of_memory(ugv_recorder *recorder, uint64_t t, uint32_t pool,
                              uint64_t requested_bytes);
void ugv_record_maintenance(ugv_recorder *recorder, uint64_t t);
void ugv_record_discarded(ugv_recorder *recorder, uint64_t t, uint32_t queue, uint64_t list);

/* What the code under test decides: */
void ugv_record_slot_allocated(ugv_recorder *recorder, uint64_t t, uint64_t resource,
                               uint64_t heap, uint64_t offset, uint64_t bytes);
void ugv_record_slot_freed(ugv_recorder *recorder, uint64_t t, uint64_t resource, uint64_t heap,
                           uint64_t offset, uint64_t bytes);
void ugv_record_heap_created(ugv_recorder *recorder, uint64_t t, uint64_t heap, uint32_t pool,
                             uint64_t bytes);
void ugv_record_heap_destroyed(ugv_recorder *recorder, uint64_t t, uint64_t heap,
                               uint64_t bytes);
void ugv_record_resource_ended(ugv_recorder *recorder, uint64_t t, uint64_t resource);
void ugv_record_resource_revived(ugv_recorder *recorder, uint64_t t, uint64_t resource);
void ugv_record_zeroing_issued(ugv_recorder *recorder, uint64_t t, uint32_t queue, uint64_t heap,
                               uint64_t offset, uint64_t bytes);
void ugv_record_step_done(ugv_recorder *recorder, uint64_t t, uint64_t examined);
void ugv_record_snapshot(ugv_recorder *recorder, uint64_t t, uint64_t streamed_bytes,
                         uint64_t heap_bytes, uint64_t dead_bytes, uint64_t free_bytes);
void ugv_record_slot_used(ugv_recorder *recorder, uint64_t t, uint64_t resource, uint32_t queue,
                          uint64_t list, uint64_t heap, uint64_t offset);

/* A record type of your own. `type` is the number from 32768 that `records` in the settings
 * gives to its name. */
void ugv_record_custom(ugv_recorder *recorder, uint64_t t, uint16_t type, uint32_t small_value,
                       const uint64_t data[5]);

#else /* UGV_RECORD_OFF */

static inline ugv_record_status ugv_recorder_open(ugv_recorder **recorder,
                                                  const ugv_recorder_config *config)
{
    (void)config;
    if (recorder) {
        *recorder = NULL;
    }
    return UGV_RECORD_OK;
}
static inline ugv_record_status ugv_recorder_flush(ugv_recorder *recorder)
{
    (void)recorder;
    return UGV_RECORD_OK;
}
static inline ugv_record_status ugv_recorder_close(ugv_recorder *recorder)
{
    (void)recorder;
    return UGV_RECORD_OK;
}
static inline uint64_t ugv_recorder_dropped(const ugv_recorder *recorder)
{
    (void)recorder;
    return 0;
}
static inline void ugv_record_resource_created(ugv_recorder *recorder, uint64_t t, uint64_t id,
                                               const ugv_record_desc *desc)
{
    (void)recorder; (void)t; (void)id; (void)desc;
}
static inline void ugv_record_range_assigned(ugv_recorder *recorder, uint64_t t, uint64_t id,
                                             uint64_t start, uint64_t bytes)
{
    (void)recorder; (void)t; (void)id; (void)start; (void)bytes;
}
static inline void ugv_record_covered(ugv_recorder *recorder, uint64_t t, uint64_t id,
                                      uint64_t by)
{
    (void)recorder; (void)t; (void)id; (void)by;
}
static inline void ugv_record_uncovered(ugv_recorder *recorder, uint64_t t, uint64_t id,
                                        uint64_t by)
{
    (void)recorder; (void)t; (void)id; (void)by;
}
static inline void ugv_record_first_use(ugv_recorder *recorder, uint64_t t, uint64_t id,
                                        uint32_t queue, ugv_record_use kind, uint64_t list)
{
    (void)recorder; (void)t; (void)id; (void)queue; (void)kind; (void)list;
}
static inline void ugv_record_whole_upload(ugv_recorder *recorder, uint64_t t, uint64_t id,
                                           uint32_t queue, uint64_t list)
{
    (void)recorder; (void)t; (void)id; (void)queue; (void)list;
}
static inline void ugv_record_pinned(ugv_recorder *recorder, uint64_t t, uint64_t id)
{
    (void)recorder; (void)t; (void)id;
}
static inline void ugv_record_unpinned(ugv_recorder *recorder, uint64_t t, uint64_t id)
{
    (void)recorder; (void)t; (void)id;
}
static inline void ugv_record_released(ugv_recorder *recorder, uint64_t t, uint64_t id)
{
    (void)recorder; (void)t; (void)id;
}
static inline void ugv_record_submitted(ugv_recorder *recorder, uint64_t t, uint32_t queue,
                                        uint64_t submission, uint64_t list)
{
    (void)recorder; (void)t; (void)queue; (void)submission; (void)list;
}
static inline void ugv_record_fence_completed(ugv_recorder *recorder, uint64_t t,
                                              uint32_t queue, uint64_t submission,
                                              uint64_t delay_ns)
{
    (void)recorder; (void)t; (void)queue; (void)submission; (void)delay_ns;
}
static inline void ugv_record_out_of_memory(ugv_recorder *recorder, uint64_t t, uint32_t pool,
                                            uint64_t requested_bytes)
{
    (void)recorder; (void)t; (void)pool; (void)requested_bytes;
}
static inline void ugv_record_maintenance(ugv_recorder *recorder, uint64_t t)
{
    (void)recorder; (void)t;
}
static inline void ugv_record_discarded(ugv_recorder *recorder, uint64_t t, uint32_t queue,
                                        uint64_t list)
{
    (void)recorder; (void)t; (void)queue; (void)list;
}
static inline void ugv_record_slot_allocated(ugv_recorder *recorder, uint64_t t,
                                             uint64_t resource, uint64_t heap, uint64_t offset,
                                             uint64_t bytes)
{
    (void)recorder; (void)t; (void)resource; (void)heap; (void)offset; (void)bytes;
}
static inline void ugv_record_slot_freed(ugv_recorder *recorder, uint64_t t, uint64_t resource,
                                         uint64_t heap, uint64_t offset, uint64_t bytes)
{
    (void)recorder; (void)t; (void)resource; (void)heap; (void)offset; (void)bytes;
}
static inline void ugv_record_heap_created(ugv_recorder *recorder, uint64_t t, uint64_t heap,
                                           uint32_t pool, uint64_t bytes)
{
    (void)recorder; (void)t; (void)heap; (void)pool; (void)bytes;
}
static inline void ugv_record_heap_destroyed(ugv_recorder *recorder, uint64_t t, uint64_t heap,
                                             uint64_t bytes)
{
    (void)recorder; (void)t; (void)heap; (void)bytes;
}
static inline void ugv_record_resource_ended(ugv_recorder *recorder, uint64_t t,
                                             uint64_t resource)
{
    (void)recorder; (void)t; (void)resource;
}
static inline void ugv_record_resource_revived(ugv_recorder *recorder, uint64_t t,
                                               uint64_t resource)
{
    (void)recorder; (void)t; (void)resource;
}
static inline void ugv_record_zeroing_issued(ugv_recorder *recorder, uint64_t t, uint32_t queue,
                                             uint64_t heap, uint64_t offset, uint64_t bytes)
{
    (void)recorder; (void)t; (void)queue; (void)heap; (void)offset; (void)bytes;
}
static inline void ugv_record_step_done(ugv_recorder *recorder, uint64_t t, uint64_t examined)
{
    (void)recorder; (void)t; (void)examined;
}
static inline void ugv_record_snapshot(ugv_recorder *recorder, uint64_t t,
                                       uint64_t streamed_bytes, uint64_t heap_bytes,
                                       uint64_t dead_bytes, uint64_t free_bytes)
{
    (void)recorder; (void)t; (void)streamed_bytes; (void)heap_bytes; (void)dead_bytes;
    (void)free_bytes;
}
static inline void ugv_record_slot_used(ugv_recorder *recorder, uint64_t t, uint64_t resource,
                                        uint32_t queue, uint64_t list, uint64_t heap,
                                        uint64_t offset)
{
    (void)recorder; (void)t; (void)resource; (void)queue; (void)list; (void)heap;
    (void)offset;
}
static inline void ugv_record_custom(ugv_recorder *recorder, uint64_t t, uint16_t type,
                                     uint32_t small_value, const uint64_t data[5])
{
    (void)recorder; (void)t; (void)type; (void)small_value; (void)data;
}

#endif /* UGV_RECORD_OFF */

#ifdef __cplusplus
}
#endif

#endif /* UGV_RECORD_H */
