/* A small allocator for GPU memory in C, tested against the fake GPU of `ugv`.
 *
 * It cuts heaps into slots of one size, a power of two, and gives each large resource a heap
 * of its own. A dead slot waits until the GPU is done with it, queue by queue. Memory that
 * something else has used is zeroed before it is used again.
 *
 * `tests/twin/mod.rs` is the same allocator in Rust. A test compares every step of the two, so
 * a change of one has to be made in the other, too. */
#include "ugv.h"

#include "system.h"

enum { MAX_QUEUES = 8, TRIES = 8, BUCKETS = 4096, EMPTY_STEPS = 10 };

/* Repeats a call that failed for no lasting reason. */
#define RETRY(status, call)                                                               \
    for (int tries_ = 0; tries_ == 0 || ((status) == UGV_FAILED && tries_ < TRIES); tries_++) \
    (status) = (call)

typedef struct entry {
    struct entry *next;
    uint64_t a, b;
} entry;

/* Finds things by two numbers. Each begins with an `entry`. */
typedef struct table {
    entry *buckets[BUCKETS];
} table;

typedef struct slot {
    struct heap *heap;
    uint64_t offset;
    uint64_t placement;
    /* A new number each time that it is given out. 0 if it never was: then it is clean. */
    uint64_t number;
    /* What it belongs to. NULL if the application has used the name again. */
    struct resource *owner;
    uint64_t resource;
    int taken, dead, came_back;
    /* How many lists use it that are not submitted yet. */
    uint32_t open;
    /* For each queue, the fence value after its last use. */
    uint64_t used[MAX_QUEUES];
    /* While it is dead, its place among those that wait for the same queue. */
    struct queue *waits_for;
    struct slot *previous, *next;
} slot;

typedef struct heap {
    uint64_t id, slot_bytes;
    uint32_t pool, count, free_count;
    /* For one resource only. */
    int own;
    /* The maintenance step in which its last slot was freed. */
    uint64_t empty_since;
    slot *slots;
    /* The free ones. The last one is given out next. */
    uint32_t *free_slots;
    struct heap *next_gone;
} heap;

typedef struct queue {
    /* The last fence value that was signalled, and the last one that was reached. */
    uint64_t signaled, reached;
    /* It has got work since the last signal. */
    int owes_signal;
    /* Dead slots, sorted by the value that they wait for. */
    slot *first, *last;
} queue;

typedef struct resource {
    entry name;
    uint64_t bytes, alignment;
    uint32_t pool, pins;
    int dedicated;
    /* The application does not want it any more. */
    int gone;
    slot *place;
} resource;

typedef struct use {
    slot *place;
    uint64_t number;
    uint32_t kind;
} use;

/* A command list. It is kept after the submission, as it can be submitted again. */
typedef struct list {
    entry name;
    int submitted;
    size_t count, room;
    use *uses;
} list;

typedef enum bug { NO_BUG, ZEROING_FORGOTTEN, FENCE_TOO_EARLY, SECOND_DEATH_MISSED } bug;

typedef struct allocator {
    const ugv_harness *gpu;
    mutex lock;
    int fullest;
    bug mistake;
    uint32_t queue_count;
    uint64_t unit, alignment, usual_heap;
    queue queues[MAX_QUEUES];
    /* In the order in which they were made. */
    heap **heaps;
    size_t heap_count, heap_room;
    /* Destroyed ones. Old lists may still point to their slots. */
    heap *gone;
    table resources, lists;
    uint64_t numbers, steps;
    uint64_t heap_bytes, slot_bytes, dead_bytes;
} allocator;

/* ---- Small things ---- */

static void take_lock(allocator *al)
{
    ugv_lock_wanted(&al->lock, "books", 0);
    mutex_lock(&al->lock);
}

static void give_lock(allocator *al)
{
    mutex_unlock(&al->lock);
    ugv_lock_released(&al->lock);
}

static void *zeroed(size_t count, size_t size)
{
    void *memory = calloc(count, size);
    CHECK(memory != NULL);
    return memory;
}

static entry **find(table *t, uint64_t a, uint64_t b)
{
    entry **at = &t->buckets[(a * 31 + b) % BUCKETS];
    while (*at && ((*at)->a != a || (*at)->b != b)) {
        at = &(*at)->next;
    }
    return at;
}

static void insert(entry **at, void *what, uint64_t a, uint64_t b)
{
    entry *e = (entry *)what;
    e->a = a;
    e->b = b;
    *at = e;
}

static resource *find_resource(allocator *al, uint64_t id)
{
    return (resource *)(void *)*find(&al->resources, id, 0);
}

static uint64_t round_up(uint64_t bytes, uint64_t to)
{
    return (bytes + to - 1) / to * to;
}

/* ---- Fences ---- */

/* Makes good for a signal that is missing. */
static void signal_queue(allocator *al, uint32_t q, int tries)
{
    queue *on = &al->queues[q];
    for (; on->owes_signal && tries > 0; tries--) {
        if (ugv_signal(al->gpu, q, on->signaled + 1) == UGV_OK) {
            on->signaled++;
            on->owes_signal = 0;
        }
    }
}

/* Notes that the last work on this queue uses the slot. */
static void used_by(allocator *al, slot *s, uint32_t q, uint64_t value)
{
    s->used[q] = al->mistake == FENCE_TOO_EARLY ? value - 1 : value;
}

static void stop_waiting(slot *s)
{
    queue *q = s->waits_for;
    if (q) {
        *(s->previous ? &s->previous->next : &q->first) = s->next;
        *(s->next ? &s->next->previous : &q->last) = s->previous;
        s->waits_for = NULL;
        s->previous = s->next = NULL;
    }
}

/* The first queue that still uses the slot, or `queue_count`. */
static uint32_t used_on(const allocator *al, const slot *s)
{
    uint32_t q = 0;
    while (q < al->queue_count && s->used[q] <= al->queues[q].reached) {
        q++;
    }
    return q;
}

/* Puts a dead slot where maintenance finds it once the GPU is done with it. */
static void wait_for_gpu(allocator *al, slot *s)
{
    uint32_t q = used_on(al, s) % al->queue_count;
    queue *on = &al->queues[q];
    slot *before;
    stop_waiting(s);
    before = on->last;
    /* Mostly, the last one has waited for the same value or an earlier one. */
    while (before && before->used[q] > s->used[q]) {
        before = before->previous;
    }
    s->waits_for = on;
    s->previous = before;
    s->next = before ? before->next : on->first;
    *(before ? &before->next : &on->first) = s;
    *(s->next ? &s->next->previous : &on->last) = s;
}

/* ---- Slots ---- */

static void die(allocator *al, slot *s)
{
    s->dead = 1;
    al->dead_bytes += s->heap->slot_bytes;
    ugv_report_resource_ended(al->gpu, s->resource);
    if (al->mistake == SECOND_DEATH_MISSED && s->came_back) {
        return;
    }
    if (s->open == 0) {
        wait_for_gpu(al, s);
    }
}

static void revive(allocator *al, slot *s)
{
    s->dead = 0;
    s->came_back = 1;
    al->dead_bytes -= s->heap->slot_bytes;
    stop_waiting(s);
    ugv_report_resource_revived(al->gpu, s->resource);
}

/* A list that uses the slot was submitted or thrown away. */
static void close_use(allocator *al, slot *s)
{
    s->open--;
    if (s->dead && s->open == 0) {
        wait_for_gpu(al, s);
    }
}

static heap *new_heap(allocator *al, uint32_t pool, uint64_t slot_bytes, int own)
{
    uint64_t count = own || slot_bytes > al->usual_heap ? 1 : al->usual_heap / slot_bytes;
    uint64_t id = 0;
    ugv_status status = UGV_FAILED;
    heap *h;
    uint32_t i;
    RETRY(status, ugv_create_heap(al->gpu, pool, count * slot_bytes, &id));
    if (status != UGV_OK) {
        return NULL;
    }
    al->heap_bytes += count * slot_bytes;
    ugv_report_heap_created(al->gpu, id, pool, count * slot_bytes);
    h = (heap *)zeroed(1, sizeof *h);
    h->id = id;
    h->pool = pool;
    h->own = own;
    h->slot_bytes = slot_bytes;
    h->count = h->free_count = (uint32_t)count;
    h->slots = (slot *)zeroed(h->count, sizeof(slot));
    h->free_slots = (uint32_t *)zeroed(h->count, sizeof(uint32_t));
    for (i = 0; i < h->count; i++) {
        h->slots[i].heap = h;
        h->slots[i].offset = i * slot_bytes;
        h->free_slots[i] = h->count - 1 - i;
    }
    if (al->heap_count == al->heap_room) {
        al->heap_room = al->heap_room * 2 + 16;
        al->heaps = (heap **)realloc(al->heaps, al->heap_room * sizeof *al->heaps);
        CHECK(al->heaps != NULL);
    }
    al->heaps[al->heap_count++] = h;
    return h;
}

/* A slot for a resource that `q` is going to use, or NULL if there is no memory. */
static slot *allocate(allocator *al, resource *r, uint32_t q)
{
    int own = r->dedicated || r->bytes > al->usual_heap / 2;
    uint64_t least = al->alignment > al->unit ? al->alignment : al->unit;
    uint64_t bytes = least;
    ugv_status status = UGV_FAILED;
    heap *h = NULL;
    slot *s;
    size_t i;
    while (!own && (bytes < r->bytes || bytes < r->alignment)) {
        bytes *= 2;
    }
    if (own) {
        bytes = round_up(r->bytes, least);
    }
    for (i = 0; i < al->heap_count; i++) {
        heap *other = al->heaps[i];
        if (other->free_count > 0 && other->slot_bytes == bytes && other->pool == r->pool
            && other->own == own && (!h || (al->fullest && other->free_count < h->free_count))) {
            h = other;
        }
    }
    if (!h) {
        h = new_heap(al, r->pool, bytes, own);
    }
    if (!h) {
        return NULL;
    }
    s = &h->slots[h->free_slots[h->free_count - 1]];
    RETRY(status, ugv_place(al->gpu, h->id, s->offset, bytes, &s->placement));
    if (status != UGV_OK) {
        return NULL;
    }
    memset(s->used, 0, sizeof s->used);
    if (s->number != 0 && al->mistake != ZEROING_FORGOTTEN) {
        RETRY(status, ugv_copy_zeros(al->gpu, q, h->id, s->offset, bytes));
        if (status != UGV_OK) {
            RETRY(status, ugv_unplace(al->gpu, s->placement));
            return NULL;
        }
        al->queues[q].owes_signal = 1;
        s->used[q] = al->queues[q].signaled + 1;
        ugv_report_zeroing_issued(al->gpu, q, h->id, s->offset, bytes);
    }
    h->free_count--;
    s->number = ++al->numbers;
    s->owner = r;
    s->resource = r->name.a;
    s->taken = 1;
    s->dead = s->came_back = 0;
    s->open = 0;
    al->slot_bytes += bytes;
    ugv_report_slot_allocated(al->gpu, s->resource, h->id, s->offset, bytes);
    return s;
}

/* Gives a dead slot back. */
static void free_slot(allocator *al, slot *s)
{
    heap *h = s->heap;
    ugv_status status = UGV_FAILED;
    stop_waiting(s);
    RETRY(status, ugv_unplace(al->gpu, s->placement));
    ugv_report_slot_freed(al->gpu, s->resource, h->id, s->offset, h->slot_bytes);
    if (s->owner) {
        s->owner->place = NULL;
    }
    s->taken = 0;
    al->slot_bytes -= h->slot_bytes;
    al->dead_bytes -= h->slot_bytes;
    h->free_slots[h->free_count++] = (uint32_t)(s - h->slots);
    h->empty_since = al->steps;
}

/* Destroys the heaps that have been empty for so many maintenance steps. */
static void destroy_heaps(allocator *al, uint64_t steps)
{
    size_t kept = 0, i;
    for (i = 0; i < al->heap_count; i++) {
        heap *h = al->heaps[i];
        ugv_status status = UGV_FAILED;
        if (h->free_count == h->count && al->steps - h->empty_since >= steps) {
            RETRY(status, ugv_destroy_heap(al->gpu, h->id));
        }
        if (status == UGV_OK) {
            al->heap_bytes -= h->count * h->slot_bytes;
            ugv_report_heap_destroyed(al->gpu, h->id, h->count * h->slot_bytes);
            h->next_gone = al->gone;
            al->gone = h;
        } else {
            al->heaps[kept++] = h;
        }
    }
    al->heap_count = kept;
}

/* ---- Command lists ---- */

static list *find_list(allocator *al, uint32_t q, uint64_t number)
{
    entry **at = find(&al->lists, number, q);
    if (!*at) {
        insert(at, zeroed(1, sizeof(list)), number, q);
    }
    return (list *)(void *)*at;
}

static void use_resource(allocator *al, const ugv_input *in, uint32_t kind)
{
    list *l = find_list(al, in->queue, in->list);
    resource *r = find_resource(al, in->id);
    slot *s;
    if (l->submitted) {
        /* It begins anew, also if there is no memory now. */
        l->submitted = 0;
        l->count = 0;
    }
    if (!r) {
        return;
    }
    r->gone = 0;
    if (r->place && r->place->dead) {
        revive(al, r->place);
    } else if (!r->place) {
        r->place = allocate(al, r, in->queue);
    }
    s = r->place;
    if (!s) {
        /* The use is left out. The next one tries again. */
        return;
    }
    if (l->count == l->room) {
        l->room = l->room * 2 + 16;
        l->uses = (use *)realloc(l->uses, l->room * sizeof *l->uses);
        CHECK(l->uses != NULL);
    }
    l->uses[l->count].place = s;
    l->uses[l->count].number = s->number;
    l->uses[l->count].kind = kind;
    l->count++;
    s->open++;
    ugv_report_slot_used(al->gpu, s->resource, in->queue, in->list, s->heap->id, s->offset);
}

/* The list was reset. */
static void throw_away(allocator *al, uint32_t q, uint64_t number)
{
    entry **at = find(&al->lists, number, q);
    list *l = (list *)(void *)*at;
    size_t i;
    if (!l) {
        return;
    }
    for (i = 0; i < l->count && !l->submitted; i++) {
        close_use(al, l->uses[i].place);
    }
    *at = l->name.next;
    free(l->uses);
    free(l);
}

/* It gives its lock back while it submits and in the middle of a maintenance step, so its calls
 * can overlap. A recording does not say how far each of two such calls was, and a replay makes
 * one after the other. Built with ONE_CALL_AT_A_TIME, it keeps its lock for the whole call. Then
 * a replay has to repeat every decision. */
static void let_others_in(allocator *al)
{
#ifdef ONE_CALL_AT_A_TIME
    (void)al;
#else
    give_lock(al);
#endif
}

/* The same place, afterwards. */
static void go_on(allocator *al, const char *point)
{
#ifdef ONE_CALL_AT_A_TIME
    (void)al;
    (void)point;
#else
    ugv_point(al->gpu, point);
    take_lock(al);
#endif
}

static void submit(allocator *al, uint32_t q, uint64_t number)
{
    list *l = find_list(al, q, number);
    ugv_access *accesses = (ugv_access *)zeroed(l->count + 1, sizeof *accesses);
    ugv_status status = UGV_FAILED;
    size_t count = 0, i;
    uint32_t other;
    for (i = 0; i < l->count; i++) {
        use u = l->uses[i];
        if (l->submitted) {
            /* Between two submissions, a list keeps nothing. */
            if (!u.place->taken || u.place->number != u.number) {
                continue;
            }
            u.place->open++;
        }
        accesses[count].placement = u.place->placement;
        accesses[count].kind = u.kind;
        l->uses[count++] = u;
    }
    l->count = count;
    l->submitted = 1;
    /* Simple and coarse: start after everything that the other queues have. */
    for (other = 0; other < al->queue_count; other++) {
        uint64_t value;
        if (other == q) {
            continue;
        }
        signal_queue(al, other, TRIES);
        value = al->queues[other].signaled;
        status = UGV_FAILED;
        RETRY(status, ugv_queue_wait(al->gpu, q, other, value));
        if (status != UGV_OK) {
            ugv_wait(al->gpu, other, value);
        }
    }
    /* Maintenance may run now. The slots are safe from it, as the list is still open. */
    let_others_in(al);
    status = UGV_FAILED;
    RETRY(status, ugv_submit(al->gpu, q, accesses, count));
    go_on(al, "submitted, not signalled");
    free(accesses);
    for (i = 0; i < count; i++) {
        if (status == UGV_OK) {
            used_by(al, l->uses[i].place, q, al->queues[q].signaled + 1);
        }
        close_use(al, l->uses[i].place);
    }
    if (status == UGV_OK) {
        /* If this fails, a later signal covers the work as well. */
        al->queues[q].owes_signal = 1;
        signal_queue(al, q, 1);
    }
}

/* ---- What ugv calls ---- */

/* The application may have changed its mind about a resource. */
static void settle(allocator *al, resource *r)
{
    int dead = r->gone && r->pins == 0;
    if (r->place && dead && !r->place->dead) {
        die(al, r->place);
    } else if (r->place && !dead && r->place->dead) {
        revive(al, r->place);
    }
}

static void create_resource(allocator *al, const ugv_input *in)
{
    entry **at = find(&al->resources, in->id, 0);
    resource *r = (resource *)(void *)*at;
    if (r) {
        /* The name is used again, for something else. */
        if (r->place) {
            r->place->owner = NULL;
            if (!r->place->dead) {
                die(al, r->place);
            }
        }
        *at = r->name.next;
        free(r);
    }
    if (in->memory == UGV_MEMORY_PAGE_MAPPED) {
        /* Not supported here. */
        return;
    }
    r = (resource *)zeroed(1, sizeof *r);
    r->bytes = in->bytes;
    r->alignment = in->alignment;
    r->pool = in->pool;
    r->dedicated = in->memory == UGV_MEMORY_DEDICATED;
    insert(find(&al->resources, in->id, 0), r, in->id, 0);
}

static ugv_status input(void *subject, const ugv_input *in)
{
    static const uint32_t kinds[] = {UGV_WRITE_PART, UGV_READ, UGV_TOUCH, UGV_READ};
    allocator *al = (allocator *)subject;
    resource *r;
    take_lock(al);
    ugv_log_input(al->gpu, in);
    r = find_resource(al, in->id);
    switch (in->type) {
    case UGV_RESOURCE_CREATED:
        create_resource(al, in);
        break;
    case UGV_WHOLE_UPLOAD:
        use_resource(al, in, UGV_WRITE_ALL);
        break;
    case UGV_FIRST_USE:
        use_resource(al, in, kinds[in->use]);
        break;
    case UGV_SUBMITTED:
        submit(al, in->queue, in->list);
        if (in->list == 0) {
            /* The next uses belong to another list, which has no number either. */
            throw_away(al, in->queue, 0);
        }
        break;
    case UGV_DISCARDED:
        throw_away(al, in->queue, in->list);
        break;
    case UGV_COVERED:
    case UGV_RELEASED:
    case UGV_UNCOVERED:
    case UGV_PINNED:
    case UGV_UNPINNED:
        if (r) {
            if (in->type == UGV_PINNED) {
                r->pins++;
            } else if (in->type == UGV_UNPINNED) {
                r->pins -= r->pins > 0;
            } else {
                r->gone = in->type != UGV_UNCOVERED;
            }
            settle(al, r);
        }
        break;
    default:
        /* Addresses do not matter here. */
        break;
    }
    give_lock(al);
    return UGV_OK;
}

static ugv_status maintain(void *subject)
{
    allocator *al = (allocator *)subject;
    uint64_t examined = 0;
    uint32_t q;
    take_lock(al);
    ugv_log_maintenance(al->gpu);
    al->steps++;
    for (q = 0; q < al->queue_count; q++) {
        uint64_t value = 0;
        signal_queue(al, q, 1);
        if (ugv_completed(al->gpu, q, &value) == UGV_OK) {
            al->queues[q].reached = value;
        }
    }
    for (q = 0; q < al->queue_count; q++) {
        slot *s;
        while ((s = al->queues[q].first) != NULL && s->used[q] <= al->queues[q].reached) {
            examined++;
            stop_waiting(s);
            if (s->open > 0) {
                /* It comes back when the last list is closed. */
                continue;
            }
            if (used_on(al, s) < al->queue_count) {
                wait_for_gpu(al, s);
            } else {
                free_slot(al, s);
            }
        }
    }
    let_others_in(al);
    go_on(al, "slots freed, heaps not");
    examined += al->heap_count;
    destroy_heaps(al, EMPTY_STEPS);
    give_lock(al);
    ugv_report_step_done(al->gpu, examined);
    return UGV_OK;
}

static ugv_status memory(void *subject, ugv_memory *figures)
{
    allocator *al = (allocator *)subject;
    take_lock(al);
    figures->heap_bytes = al->heap_bytes;
    figures->dead_bytes = al->dead_bytes;
    figures->free_bytes = al->heap_bytes - al->slot_bytes;
    give_lock(al);
    return UGV_OK;
}

static ugv_status create(void *user, const ugv_setup *setup, void **subject)
{
    allocator *al = (allocator *)zeroed(1, sizeof *al);
    const ugv_bug *bugs = (const ugv_bug *)user;
    al->gpu = setup->harness;
    al->fullest = strcmp(setup->config, "fullest-heap") == 0;
    while (setup->bug && strcmp(setup->bug, bugs[al->mistake].name) != 0) {
        al->mistake = (bug)(al->mistake + 1);
    }
    al->mistake = setup->bug ? (bug)(al->mistake + 1) : NO_BUG;
    al->queue_count = setup->queues;
    al->unit = setup->unit_bytes;
    al->alignment = setup->alignment;
    al->usual_heap = setup->heap_bytes;
    if (setup->queues > MAX_QUEUES) {
        free(al);
        return ugv_fail(setup->harness, "this allocator knows 8 queues at most");
    }
    mutex_init(&al->lock);
    *subject = al;
    return UGV_OK;
}

static ugv_status destroy(void *subject)
{
    allocator *al = (allocator *)subject;
    size_t i;
    uint32_t q, n;
    for (i = 0; i < al->heap_count; i++) {
        for (n = 0; n < al->heaps[i]->count; n++) {
            slot *s = &al->heaps[i]->slots[n];
            if (s->taken && !s->dead) {
                die(al, s);
            }
        }
    }
    for (q = 0; q < al->queue_count; q++) {
        ugv_status status = UGV_FAILED;
        signal_queue(al, q, TRIES);
        RETRY(status, ugv_wait(al->gpu, q, al->queues[q].signaled));
    }
    for (i = 0; i < al->heap_count; i++) {
        for (n = 0; n < al->heaps[i]->count; n++) {
            if (al->heaps[i]->slots[n].taken) {
                free_slot(al, &al->heaps[i]->slots[n]);
            }
        }
    }
    destroy_heaps(al, 0);

    for (i = 0; i < BUCKETS; i++) {
        entry *e;
        while ((e = al->resources.buckets[i]) != NULL) {
            al->resources.buckets[i] = e->next;
            free(e);
        }
        while ((e = al->lists.buckets[i]) != NULL) {
            al->lists.buckets[i] = e->next;
            free(((list *)(void *)e)->uses);
            free(e);
        }
    }
    while (al->gone) {
        heap *h = al->gone;
        al->gone = h->next_gone;
        free(h->slots);
        free(h->free_slots);
        free(h);
    }
    free(al->heaps);
    free(al);
    return UGV_OK;
}

int main(int argc, char **argv)
{
    static const char *const configs[] = {"oldest-heap", "fullest-heap"};
    /* In the order of `bug`. */
    static ugv_bug bugs[3];
    ugv_target target;
    bugs[0].name = "zeroing-forgotten";
    bugs[0].rule = 2;
    bugs[0].workload = "streaming";
    bugs[1].name = "fence-too-early";
    bugs[1].rule = 1;
    bugs[1].workload = "shared-queues";
    bugs[1].faults = "late-fence";
    bugs[2].name = "second-death-missed";
    bugs[2].rule = 3;
    bugs[2].workload = "streaming";
    memset(&target, 0, sizeof target);
    target.struct_bytes = sizeof target;
    target.version = UGV_VERSION;
    target.name = "twin";
    target.configs = configs;
    target.config_count = 2;
    target.bugs = bugs;
    target.bug_count = 3;
    target.user = bugs;
    target.create = create;
    target.input = input;
    target.maintain = maintain;
    target.memory = memory;
    target.destroy = destroy;
    target.records_inputs = 1;
    target.announces_all_locks = 1;
    return ugv_main(argc, argv, &target);
}
