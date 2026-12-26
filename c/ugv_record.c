/* The recorder of ugv_record.h.
 *
 * MIT OR Apache-2.0, https://github.com/grzegorz2047/Universal-GPU-Verificator */
#include "ugv_record.h"

#ifndef UGV_RECORD_OFF

#include <string.h>

/* ---- Atomic numbers ----
 *
 * Those of C11, and where they are missing (C++, and C in many versions of MSVC) those of the
 * compiler. `add` returns the old value. `swap` stores `to` if the value is `*from`, and
 * otherwise loads the value into `*from`; it may fail for no reason. */

#if !defined(__cplusplus) && defined(__STDC_VERSION__) && __STDC_VERSION__ >= 201112L \
    && !defined(__STDC_NO_ATOMICS__)

#include <stdatomic.h>
typedef _Atomic uint64_t atomic_u64;

#define LOAD_RELAXED(p) atomic_load_explicit((p), memory_order_relaxed)
#define LOAD_ACQUIRE(p) atomic_load_explicit((p), memory_order_acquire)
#define STORE_RELEASE(p, v) atomic_store_explicit((p), (v), memory_order_release)
#define ADD(p, v) atomic_fetch_add_explicit((p), (v), memory_order_relaxed)
#define SWAP(p, from, to)                                                                    \
    atomic_compare_exchange_weak_explicit((p), (from), (to), memory_order_acquire,           \
                                          memory_order_relaxed)

#elif defined(__GNUC__)

typedef uint64_t atomic_u64;

#define LOAD_RELAXED(p) __atomic_load_n((p), __ATOMIC_RELAXED)
#define LOAD_ACQUIRE(p) __atomic_load_n((p), __ATOMIC_ACQUIRE)
#define STORE_RELEASE(p, v) __atomic_store_n((p), (v), __ATOMIC_RELEASE)
#define ADD(p, v) __atomic_fetch_add((p), (v), __ATOMIC_RELAXED)
#define SWAP(p, from, to)                                                                    \
    __atomic_compare_exchange_n((p), (from), (to), 1, __ATOMIC_ACQUIRE, __ATOMIC_RELAXED)

#elif defined(_MSC_VER)

#include <intrin.h>
typedef volatile __int64 atomic_u64;

static int swap_u64(atomic_u64 *p, uint64_t *from, uint64_t to)
{
    const uint64_t expected = *from;
    *from = (uint64_t)_InterlockedCompareExchange64(p, (__int64)to, (__int64)expected);
    return *from == expected;
}

#if defined(_M_X64) && !defined(_M_ARM64EC)
/* Every load of this processor acquires, and every store releases. Only the compiler has to
 * keep the order. ARM64EC says that it is x64, too, but does not do this. */
static uint64_t load_u64(const atomic_u64 *p)
{
    const uint64_t value = (uint64_t)__iso_volatile_load64(p);
    _ReadWriteBarrier();
    return value;
}

static void store_u64(atomic_u64 *p, uint64_t value)
{
    _ReadWriteBarrier();
    __iso_volatile_store64(p, (__int64)value);
}
#else
static uint64_t load_u64(const atomic_u64 *p)
{
    return (uint64_t)_InterlockedCompareExchange64((atomic_u64 *)p, 0, 0);
}

static void store_u64(atomic_u64 *p, uint64_t value)
{
    uint64_t now = load_u64(p);
    while (!swap_u64(p, &now, value)) {
    }
}
#endif

static uint64_t add_u64(atomic_u64 *p, uint64_t value)
{
#if defined(_M_IX86)
    uint64_t now = load_u64(p);
    while (!swap_u64(p, &now, now + value)) {
    }
    return now;
#else
    return (uint64_t)_InterlockedExchangeAdd64(p, (__int64)value);
#endif
}

#define LOAD_RELAXED(p) load_u64(p)
#define LOAD_ACQUIRE(p) load_u64(p)
#define STORE_RELEASE(p, v) store_u64((p), (v))
#define ADD(p, v) add_u64((p), (v))
#define SWAP(p, from, to) swap_u64((p), (from), (to))

#else
#error "ugv_record.c needs the atomics of C11, GCC, Clang or MSVC"
#endif

/* ---- The recorder ---- */

#define BLOCK 64u
#define WORDS 8u
/* As much as `write` gets at once. */
#define BUFFER_BYTES 4096u

/* One place in the queue. `turn` says whose turn it is: equal to the position for a thread that
 * records, one more than the position for the one that flushes. */
typedef struct slot {
    atomic_u64 turn;
    uint64_t words[WORDS];
} slot;

/* What different threads write lies in different cache lines. */
struct ugv_recorder {
    /* The next position to record into, and the next sequence number. */
    atomic_u64 tail;
    atomic_u64 next_seq;
    char padding_1[BLOCK - 16];
    atomic_u64 dropped;
    /* A ugv_record_status: why nothing is recorded any more. */
    atomic_u64 ended;
    char padding_2[BLOCK - 16];
    /* 1 while a thread flushes. The rest belongs to that thread. */
    atomic_u64 flushing;
    uint64_t head;
    uint64_t checksum;
    uint64_t records;
    size_t buffered;
    char padding_3[BLOCK - 32 - sizeof(size_t)];
    /* These never change. */
    slot *slots;
    uint64_t capacity;
    int (*write)(void *user, const void *bytes, size_t count);
    uint64_t (*now)(void *user);
    void *user;
    unsigned char buffer[BUFFER_BYTES];
};

/* Counts a record that is not written. It takes a sequence number, too, so that a gap shows
 * where records are missing. */
static void drop(ugv_recorder *r)
{
    ADD(&r->next_seq, 1);
    ADD(&r->dropped, 1);
}

/* A bounded queue for many producers and one consumer, after Dmitry Vyukov's design. */
static void push(ugv_recorder *r, uint64_t t, uint32_t type, uint32_t small_value, uint64_t a,
                 uint64_t b, uint64_t c, uint64_t d, uint64_t e)
{
    uint64_t position;
    uint64_t seq;
    slot *place;
    if (!r) {
        return;
    }
    if (LOAD_RELAXED(&r->ended) != UGV_RECORD_OK || (t == UGV_RECORD_NOW && !r->now)) {
        drop(r);
        return;
    }
    if (t == UGV_RECORD_NOW) {
        t = r->now(r->user);
    }
    seq = ADD(&r->next_seq, 1);
    position = LOAD_RELAXED(&r->tail);
    for (;;) {
        uint64_t turn;
        place = &r->slots[position & (r->capacity - 1)];
        turn = LOAD_ACQUIRE(&place->turn);
        if (turn < position) {
            ADD(&r->dropped, 1);
            return;
        }
        if (turn > position) {
            position = LOAD_RELAXED(&r->tail);
        } else if (SWAP(&r->tail, &position, position + 1)) {
            break;
        }
    }
    place->words[0] = seq;
    place->words[1] = t;
    place->words[2] = (uint64_t)small_value << 32 | type;
    place->words[3] = a;
    place->words[4] = b;
    place->words[5] = c;
    place->words[6] = d;
    place->words[7] = e;
    STORE_RELEASE(&place->turn, position + 1);
}

/* Hands the buffer to `write`. */
static ugv_record_status write_buffer(ugv_recorder *r)
{
    const size_t count = r->buffered;
    r->buffered = 0;
    if (count > 0 && r->write(r->user, r->buffer, count) != 0) {
        STORE_RELEASE(&r->ended, UGV_RECORD_WRITE_FAILED);
        return UGV_RECORD_WRITE_FAILED;
    }
    return UGV_RECORD_OK;
}

/* A block to fill, all zeros. The buffer has room for it. */
static unsigned char *next_block(ugv_recorder *r)
{
    unsigned char *block = r->buffer + r->buffered;
    memset(block, 0, BLOCK);
    r->buffered += BLOCK;
    return block;
}

/* Little-endian on every machine. */
static void put(unsigned char *to, uint64_t value)
{
    int i;
    for (i = 0; i < 8; i++) {
        to[i] = (unsigned char)(value >> (8 * i));
    }
}

/* FNV-1a. */
static void add_to_checksum(ugv_recorder *r, const unsigned char *bytes, size_t count)
{
    uint64_t sum = r->checksum;
    size_t i;
    for (i = 0; i < count; i++) {
        sum = (sum ^ bytes[i]) * UINT64_C(0x100000001b3);
    }
    r->checksum = sum;
}

/* Writes what is in the queue. It stops after a full one, even if others never stop. After a
 * failed write, it only counts the records as dropped. */
static ugv_record_status drain(ugv_recorder *r)
{
    const uint64_t end = r->head + r->capacity;
    ugv_record_status status = UGV_RECORD_OK;
    uint64_t lost = 0;
    if (LOAD_RELAXED(&r->ended) == UGV_RECORD_WRITE_FAILED) {
        status = UGV_RECORD_WRITE_FAILED;
    }
    while (r->head != end) {
        slot *place = &r->slots[r->head & (r->capacity - 1)];
        unsigned char *block;
        uint32_t i;
        if (LOAD_ACQUIRE(&place->turn) != r->head + 1) {
            break;
        }
        if (r->buffered == BUFFER_BYTES) {
            status = write_buffer(r);
            lost = status == UGV_RECORD_OK ? 0 : BUFFER_BYTES / BLOCK;
        }
        if (status == UGV_RECORD_OK) {
            block = next_block(r);
            for (i = 0; i < WORDS; i++) {
                put(block + (size_t)8 * i, place->words[i]);
            }
            add_to_checksum(r, block, BLOCK);
            r->records++;
        } else {
            lost++;
        }
        STORE_RELEASE(&place->turn, r->head + r->capacity);
        r->head++;
    }
    if (status == UGV_RECORD_OK) {
        const uint64_t last = r->buffered / BLOCK;
        status = write_buffer(r);
        lost = status == UGV_RECORD_OK ? 0 : last;
    }
    ADD(&r->dropped, lost);
    return status;
}

/* Returns UGV_RECORD_OK if this thread may flush now, also after a failed write. */
static ugv_record_status begin_flush(ugv_recorder *r)
{
    uint64_t ended;
    if (!r) {
        return UGV_RECORD_INVALID;
    }
    for (;;) {
        uint64_t idle = 0;
        if (SWAP(&r->flushing, &idle, 1)) {
            break;
        }
        if (idle != 0) {
            return UGV_RECORD_BUSY;
        }
    }
    ended = LOAD_RELAXED(&r->ended);
    if (ended == UGV_RECORD_CLOSED) {
        STORE_RELEASE(&r->flushing, 0);
        return UGV_RECORD_CLOSED;
    }
    return UGV_RECORD_OK;
}

ugv_record_status ugv_recorder_open(ugv_recorder **recorder, const ugv_recorder_config *config)
{
    const char *settings;
    size_t length;
    size_t skip;
    size_t room;
    uint64_t i;
    ugv_recorder *r;
    unsigned char *block;
    if (!recorder) {
        return UGV_RECORD_INVALID;
    }
    *recorder = NULL;
    if (!config || !config->memory || !config->write
        || config->memory_bytes < UGV_RECORDER_MIN_BYTES) {
        return UGV_RECORD_INVALID;
    }
    settings = config->settings ? config->settings : "{\"ugv\":1}";
    if (settings[strspn(settings, " \t\r\n")] != '{') {
        return UGV_RECORD_INVALID;
    }
    length = strlen(settings);

    skip = (BLOCK - (uintptr_t)config->memory % BLOCK) % BLOCK;
    r = (ugv_recorder *)(void *)((unsigned char *)config->memory + skip);
    memset((void *)r, 0, sizeof(*r));
    room = config->memory_bytes - skip - sizeof(*r);
    r->slots = (slot *)(void *)(r + 1);
    r->capacity = 2;
    while (r->capacity <= room / sizeof(slot) / 2) {
        r->capacity *= 2;
    }
    for (i = 0; i < r->capacity; i++) {
        STORE_RELEASE(&r->slots[i].turn, i);
    }
    r->write = config->write;
    r->now = config->now;
    r->user = config->user;
    r->checksum = UINT64_C(0xcbf29ce484222325);

    block = next_block(r);
    memcpy(block, "UGVTRACE", 8);
    /* The version and the size of a block. */
    put(block + 8, (uint64_t)BLOCK << 32 | 1);
    put(block + 16, length);
    add_to_checksum(r, block, BLOCK);
    while (length > 0) {
        const size_t part = length < BLOCK ? length : BLOCK;
        if (r->buffered == BUFFER_BYTES && write_buffer(r) != UGV_RECORD_OK) {
            return UGV_RECORD_WRITE_FAILED;
        }
        block = next_block(r);
        memcpy(block, settings, part);
        add_to_checksum(r, block, BLOCK);
        settings += part;
        length -= part;
    }
    if (write_buffer(r) != UGV_RECORD_OK) {
        return UGV_RECORD_WRITE_FAILED;
    }
    *recorder = r;
    return UGV_RECORD_OK;
}

ugv_record_status ugv_recorder_flush(ugv_recorder *recorder)
{
    ugv_record_status status = begin_flush(recorder);
    if (status == UGV_RECORD_OK) {
        status = drain(recorder);
        STORE_RELEASE(&recorder->flushing, 0);
    }
    return status;
}

ugv_record_status ugv_recorder_close(ugv_recorder *recorder)
{
    ugv_record_status status = begin_flush(recorder);
    if (status != UGV_RECORD_OK) {
        return status;
    }
    if (LOAD_RELAXED(&recorder->ended) == UGV_RECORD_OK) {
        STORE_RELEASE(&recorder->ended, UGV_RECORD_CLOSED);
    }
    status = drain(recorder);
    if (status == UGV_RECORD_OK) {
        /* A record that another thread did not finish is lost, and all after it. */
        const uint64_t lost = LOAD_RELAXED(&recorder->tail) - recorder->head;
        unsigned char *footer = next_block(recorder);
        ADD(&recorder->dropped, lost);
        memcpy(footer, "UGVTRFTR", 8);
        put(footer + 8, recorder->records);
        put(footer + 16, LOAD_RELAXED(&recorder->dropped));
        add_to_checksum(recorder, footer + 8, 16);
        put(footer + 24, recorder->checksum);
        status = write_buffer(recorder);
    }
    STORE_RELEASE(&recorder->flushing, 0);
    return status;
}

uint64_t ugv_recorder_dropped(const ugv_recorder *recorder)
{
    return recorder ? LOAD_RELAXED(&recorder->dropped) : 0;
}

/* ---- The record types, with the numbers and words of docs/FORMAT.md ---- */

/* One impossible value makes a reader refuse the whole recording. So a record with such a value
 * is not written, but counted as dropped. */
#define DROP_IF(recorder, condition)                                                         \
    do {                                                                                     \
        if ((recorder) && (condition)) {                                                     \
            drop(recorder);                                                                  \
            return;                                                                          \
        }                                                                                    \
    } while (0)
/* The highest number of a queue that `ugv` accepts. */
#define MAX_QUEUE 1023u

/* Two numbers in one word. */
static uint64_t pair(uint32_t low, uint32_t high)
{
    return (uint64_t)high << 32 | low;
}

void ugv_record_resource_created(ugv_recorder *recorder, uint64_t t, uint64_t id,
                                 const ugv_record_desc *desc)
{
    uint32_t exponent = 0;
    uint32_t small_value;
    DROP_IF(recorder, !desc || (uint32_t)desc->kind > UGV_RECORD_OTHER
                          || (uint32_t)desc->memory > UGV_RECORD_PAGE_MAPPED);
    if (!recorder || !desc) {
        return;
    }
    while (exponent < 63 && (UINT64_C(1) << exponent) < desc->alignment) {
        exponent++;
    }
    small_value = exponent | (uint32_t)desc->kind << 8 | (uint32_t)desc->mips << 16
                  | (uint32_t)desc->memory << 24;
    push(recorder, t, 1, small_value, id, desc->bytes, pair(desc->width, desc->height),
         pair(desc->depth, desc->format), pair(desc->other_kind, desc->pool));
}

void ugv_record_range_assigned(ugv_recorder *recorder, uint64_t t, uint64_t id, uint64_t start,
                               uint64_t bytes)
{
    DROP_IF(recorder, bytes > UINT64_MAX - start);
    push(recorder, t, 2, 0, id, start, bytes, 0, 0);
}

void ugv_record_covered(ugv_recorder *recorder, uint64_t t, uint64_t id, uint64_t by)
{
    push(recorder, t, 3, 0, id, by, 0, 0, 0);
}

void ugv_record_uncovered(ugv_recorder *recorder, uint64_t t, uint64_t id, uint64_t by)
{
    push(recorder, t, 4, 0, id, by, 0, 0, 0);
}

void ugv_record_first_use(ugv_recorder *recorder, uint64_t t, uint64_t id, uint32_t queue,
                          ugv_record_use kind, uint64_t list)
{
    DROP_IF(recorder, queue > MAX_QUEUE || (uint32_t)kind > UGV_RECORD_COPY);
    push(recorder, t, 5, queue, id, (uint64_t)kind, list, 0, 0);
}

void ugv_record_whole_upload(ugv_recorder *recorder, uint64_t t, uint64_t id, uint32_t queue,
                             uint64_t list)
{
    DROP_IF(recorder, queue > MAX_QUEUE);
    push(recorder, t, 6, queue, id, 0, list, 0, 0);
}

void ugv_record_pinned(ugv_recorder *recorder, uint64_t t, uint64_t id)
{
    push(recorder, t, 7, 0, id, 0, 0, 0, 0);
}

void ugv_record_unpinned(ugv_recorder *recorder, uint64_t t, uint64_t id)
{
    push(recorder, t, 8, 0, id, 0, 0, 0, 0);
}

void ugv_record_released(ugv_recorder *recorder, uint64_t t, uint64_t id)
{
    push(recorder, t, 9, 0, id, 0, 0, 0, 0);
}

void ugv_record_submitted(ugv_recorder *recorder, uint64_t t, uint32_t queue,
                          uint64_t submission, uint64_t list)
{
    DROP_IF(recorder, queue > MAX_QUEUE);
    push(recorder, t, 10, queue, submission, 0, list, 0, 0);
}

void ugv_record_fence_completed(ugv_recorder *recorder, uint64_t t, uint32_t queue,
                                uint64_t submission, uint64_t delay_ns)
{
    DROP_IF(recorder, queue > MAX_QUEUE);
    push(recorder, t, 11, queue, submission, delay_ns, 0, 0, 0);
}

void ugv_record_out_of_memory(ugv_recorder *recorder, uint64_t t, uint32_t pool,
                              uint64_t requested_bytes)
{
    push(recorder, t, 12, pool, requested_bytes, 0, 0, 0, 0);
}

void ugv_record_maintenance(ugv_recorder *recorder, uint64_t t)
{
    push(recorder, t, 13, 0, 0, 0, 0, 0, 0);
}

void ugv_record_discarded(ugv_recorder *recorder, uint64_t t, uint32_t queue, uint64_t list)
{
    DROP_IF(recorder, queue > MAX_QUEUE);
    push(recorder, t, 14, queue, 0, 0, list, 0, 0);
}

void ugv_record_slot_allocated(ugv_recorder *recorder, uint64_t t, uint64_t resource,
                               uint64_t heap, uint64_t offset, uint64_t bytes)
{
    DROP_IF(recorder, bytes == 0 || bytes > UINT64_MAX - offset);
    push(recorder, t, 257, 0, resource, heap, offset, bytes, 0);
}

void ugv_record_slot_freed(ugv_recorder *recorder, uint64_t t, uint64_t resource, uint64_t heap,
                           uint64_t offset, uint64_t bytes)
{
    DROP_IF(recorder, bytes > UINT64_MAX - offset);
    push(recorder, t, 258, 0, resource, heap, offset, bytes, 0);
}

void ugv_record_heap_created(ugv_recorder *recorder, uint64_t t, uint64_t heap, uint32_t pool,
                             uint64_t bytes)
{
    push(recorder, t, 259, pool, heap, bytes, 0, 0, 0);
}

void ugv_record_heap_destroyed(ugv_recorder *recorder, uint64_t t, uint64_t heap,
                               uint64_t bytes)
{
    push(recorder, t, 260, 0, heap, bytes, 0, 0, 0);
}

void ugv_record_resource_ended(ugv_recorder *recorder, uint64_t t, uint64_t resource)
{
    push(recorder, t, 261, 0, resource, 0, 0, 0, 0);
}

void ugv_record_resource_revived(ugv_recorder *recorder, uint64_t t, uint64_t resource)
{
    push(recorder, t, 262, 0, resource, 0, 0, 0, 0);
}

void ugv_record_zeroing_issued(ugv_recorder *recorder, uint64_t t, uint32_t queue, uint64_t heap,
                               uint64_t offset, uint64_t bytes)
{
    DROP_IF(recorder, queue > MAX_QUEUE || bytes > UINT64_MAX - offset);
    push(recorder, t, 263, queue, heap, offset, bytes, 0, 0);
}

void ugv_record_step_done(ugv_recorder *recorder, uint64_t t, uint64_t examined)
{
    push(recorder, t, 264, 0, examined, 0, 0, 0, 0);
}

void ugv_record_snapshot(ugv_recorder *recorder, uint64_t t, uint64_t streamed_bytes,
                         uint64_t heap_bytes, uint64_t dead_bytes, uint64_t free_bytes)
{
    push(recorder, t, 265, 0, streamed_bytes, heap_bytes, dead_bytes, free_bytes, 0);
}

void ugv_record_slot_used(ugv_recorder *recorder, uint64_t t, uint64_t resource, uint32_t queue,
                          uint64_t list, uint64_t heap, uint64_t offset)
{
    DROP_IF(recorder, queue > MAX_QUEUE);
    push(recorder, t, 266, queue, resource, heap, offset, list, 0);
}

void ugv_record_custom(ugv_recorder *recorder, uint64_t t, uint16_t type, uint32_t small_value,
                       const uint64_t data[5])
{
    DROP_IF(recorder, !data || type < 32768);
    if (data) {
        push(recorder, t, type, small_value, data[0], data[1], data[2], data[3], data[4]);
    }
}

#endif /* UGV_RECORD_OFF */
