/* Code under test that breaks the rules of ugv.h: bad_calls MISTAKE ARGUMENTS-OF-UGV...
 *
 * Without a mistake, it does nothing with the GPU, and nothing is found. */
#include "ugv.h"

#include "system.h"

static const char *mistake;
/* Not UTF-8. */
static const char broken_text[] = "\xff\xfe";

static int is(const char *name)
{
    return strcmp(mistake, name) == 0;
}

/* A pointer to nothing that no compiler complains about. */
static void *volatile nothing = NULL;

typedef struct subject {
    const ugv_harness *gpu;
    uint32_t queues, pools;
    int inputs, steps;
    /* The first subject of the program. For `calibrate`, it is the one of the live run. */
    int first;
    thread_start start;
    mutex lock;
    int thread_runs, stop, stopped_calls;
    int input_is_open, failed, input_is_over, step_is_over;
} subject;

/* For the first subject only. */
static int is_first(const subject *s, const char *name)
{
    return s->first && is(name);
}

static void set(subject *s, int *flag)
{
    mutex_lock(&s->lock);
    *flag = 1;
    mutex_unlock(&s->lock);
}

/* Waits for another thread. The limit is only there for a test that would never end. */
static void wait_until(subject *s, const int *flag)
{
    const uint64_t limit = clock_ns() + 20000000000u;
    int is_set = 0;
    while (!is_set) {
        CHECK(clock_ns() < limit);
        sleep_ms(1);
        mutex_lock(&s->lock);
        is_set = *flag != 0;
        mutex_unlock(&s->lock);
    }
}

/* Long enough for the other thread to return first, also on a busy computer. */
static void return_later(void) { sleep_ms(500); }

static void check_status(const char *call, ugv_status is_status, ugv_status expected)
{
    if (is_status != expected) {
        fprintf(stderr, "%s returned %u instead of %u\n", call, (unsigned)is_status,
                (unsigned)expected);
        exit(99);
    }
}

/* Makes one wrong call. Its name is that of the function and what is wrong. */
static ugv_status wrong_call(const ugv_harness *gpu, const ugv_input *in)
{
    ugv_input other = *in;
    ugv_access access;
    memset(&access, 0, sizeof access);
    if (is("ugv_create_heap: no place for the result")) {
        return ugv_create_heap(gpu, 0, 1 << 24, (uint64_t *)nothing);
    }
    if (is("ugv_place: no place for the result")) {
        return ugv_place(gpu, 1, 0, 1 << 24, (uint64_t *)nothing);
    }
    if (is("ugv_completed: no place for the result")) {
        return ugv_completed(gpu, 0, (uint64_t *)nothing);
    }
    if (is("ugv_free_memory: no place for the result")) {
        return ugv_free_memory(gpu, 0, (uint64_t *)nothing);
    }
    if (is("ugv_now: no place for the result")) {
        return ugv_now(gpu, (uint64_t *)nothing);
    }
    if (is("ugv_submit: no accesses, but a count")) {
        return ugv_submit(gpu, 0, (const ugv_access *)nothing, 1);
    }
    if (is("ugv_submit: unknown kind")) {
        access.kind = UGV_WRITE_ALL + 1;
        return ugv_submit(gpu, 0, &access, 1);
    }
    if (is("ugv_point: no name")) {
        return ugv_point(gpu, (const char *)nothing);
    }
    if (is("ugv_point: not UTF-8")) {
        return ugv_point(gpu, broken_text);
    }
    if (is("ugv_fail: no message")) {
        return ugv_fail(gpu, (const char *)nothing);
    }
    if (is("ugv_log_input: no input")) {
        return ugv_log_input(gpu, (const ugv_input *)nothing);
    }
    if (is("ugv_log_input: wrong size")) {
        other.struct_bytes--;
        return ugv_log_input(gpu, &other);
    }
    if (is("ugv_log_input: unknown type")) {
        other.type = 11; /* a completion, which is no input here */
        return ugv_log_input(gpu, &other);
    }
    memset(&other, 0, sizeof other);
    other.struct_bytes = sizeof other;
    other.type = UGV_FIRST_USE;
    other.use = UGV_USE_COPY + 1;
    if (is("ugv_log_input: unknown use")) {
        return ugv_log_input(gpu, &other);
    }
    other.type = UGV_RESOURCE_CREATED;
    other.use = 0;
    other.alignment = 1;
    other.kind = UGV_KIND_OTHER + 1;
    if (is("ugv_log_input: unknown kind")) {
        return ugv_log_input(gpu, &other);
    }
    other.kind = 0;
    other.alignment = 3;
    if (is("ugv_log_input: alignment")) {
        return ugv_log_input(gpu, &other);
    }
    other.alignment = 1;
    other.mips = 256;
    if (is("ugv_log_input: mips")) {
        return ugv_log_input(gpu, &other);
    }
    other.mips = 0;
    other.memory = UGV_MEMORY_PAGE_MAPPED + 1;
    if (is("ugv_log_input: unknown memory")) {
        return ugv_log_input(gpu, &other);
    }
    return UGV_OK;
}

/* Every call without a harness. There is no run that could fail. */
static void without_a_harness(const ugv_input *in)
{
    const ugv_harness *none = (const ugv_harness *)nothing;
    uint64_t result = 7;
#define NONE(call) check_status(#call, call, UGV_INVALID)
    NONE(ugv_create_heap(none, 0, 1 << 24, &result));
    NONE(ugv_destroy_heap(none, 1));
    NONE(ugv_place(none, 1, 0, 1, &result));
    NONE(ugv_unplace(none, 1));
    NONE(ugv_submit(none, 0, NULL, 0));
    NONE(ugv_signal(none, 0, 1));
    NONE(ugv_wait(none, 0, 0));
    NONE(ugv_queue_wait(none, 0, 0, 0));
    NONE(ugv_completed(none, 0, &result));
    NONE(ugv_copy_zeros(none, 0, 1, 0, 1));
    NONE(ugv_free_memory(none, 0, &result));
    NONE(ugv_now(none, &result));
    NONE(ugv_sleep_until(none, 0));
    NONE(ugv_report_slot_allocated(none, 1, 1, 0, 1));
    NONE(ugv_report_slot_freed(none, 1, 1, 0, 1));
    NONE(ugv_report_heap_created(none, 1, 0, 1));
    NONE(ugv_report_heap_destroyed(none, 1, 1));
    NONE(ugv_report_resource_ended(none, 1));
    NONE(ugv_report_resource_revived(none, 1));
    NONE(ugv_report_zeroing_issued(none, 0, 1, 0, 1));
    NONE(ugv_report_step_done(none, 1));
    NONE(ugv_report_slot_used(none, 1, 0, 0, 1, 0));
    NONE(ugv_point(none, "a point"));
    NONE(ugv_log_input(none, in));
    NONE(ugv_log_maintenance(none));
    NONE(ugv_fail(none, "a message"));
    CHECK(result == 7);
    /* Locks need no harness. Without a run that decides who goes on, nothing happens. */
    ugv_lock_wanted(&result, NULL, 0);
    ugv_lock_trying(NULL, "\xff", 1);
    ugv_lock_tried(NULL, NULL, 1, 1);
    ugv_lock_released(&result);
}

/* The GPU refuses handles that it does not know. That is no reason to end the run. */
static void unknown_handles(const subject *s)
{
    const ugv_harness *gpu = s->gpu;
    uint64_t heap = 0, result = 7, placement = 0;
    ugv_access access;
#define UNKNOWN(call) check_status(#call, call, UGV_INVALID)
    memset(&access, 0, sizeof access);
    access.placement = 999;
    UNKNOWN(ugv_create_heap(gpu, 99, 1 << 24, &result));
    UNKNOWN(ugv_create_heap(gpu, 0, 0, &result));
    UNKNOWN(ugv_destroy_heap(gpu, 999));
    UNKNOWN(ugv_place(gpu, 999, 0, 1 << 24, &result));
    UNKNOWN(ugv_unplace(gpu, 999));
    UNKNOWN(ugv_submit(gpu, 0, &access, 1));
    UNKNOWN(ugv_submit(gpu, 99, NULL, 0));
    UNKNOWN(ugv_signal(gpu, 99, 1));
    UNKNOWN(ugv_wait(gpu, 99, 0));
    UNKNOWN(ugv_queue_wait(gpu, 0, 99, 0));
    UNKNOWN(ugv_queue_wait(gpu, 99, 0, 0));
    UNKNOWN(ugv_completed(gpu, 99, &result));
    UNKNOWN(ugv_copy_zeros(gpu, 0, 999, 0, 1 << 24));
    UNKNOWN(ugv_free_memory(gpu, 99, &result));
    CHECK(result == 7);
    if (!is("unknown handles, no reports")) {
        /* Also with the first number that is too large. */
        UNKNOWN(ugv_report_heap_created(gpu, 999, 99, 1 << 24));
        UNKNOWN(ugv_report_heap_created(gpu, 999, s->pools, 1 << 24));
        UNKNOWN(ugv_report_zeroing_issued(gpu, 99, 999, 0, 1 << 24));
        UNKNOWN(ugv_report_zeroing_issued(gpu, s->queues, 999, 0, 1 << 24));
        UNKNOWN(ugv_report_slot_used(gpu, 1, 99, 0, 999, 0));
        UNKNOWN(ugv_report_slot_used(gpu, 1, s->queues, 0, 999, 0));
    }
    check_status("wait", ugv_wait(gpu, 0, 1000), UGV_NOT_SIGNALED);
    check_status("queue_wait", ugv_queue_wait(gpu, 0, 0, 1000), UGV_NOT_SIGNALED);
    check_status("free_memory", ugv_free_memory(gpu, 0, &result), UGV_OK);
    check_status("create_heap", ugv_create_heap(gpu, 0, result + 1, &heap), UGV_OUT_OF_MEMORY);
    CHECK(heap == 0);
    /* And everything goes on working. */
    check_status("create_heap", ugv_create_heap(gpu, 0, 1 << 24, &heap), UGV_OK);
    UNKNOWN(ugv_place(gpu, heap, 1 << 24, 1 << 24, &placement));
    check_status("place", ugv_place(gpu, heap, 0, 1 << 24, &placement), UGV_OK);
    UNKNOWN(ugv_destroy_heap(gpu, heap));
    access.placement = placement;
    access.kind = UGV_WRITE_ALL;
    check_status("submit", ugv_submit(gpu, 0, &access, 1), UGV_OK);
    check_status("signal", ugv_signal(gpu, 0, 1), UGV_OK);
    check_status("wait", ugv_wait(gpu, 0, 1), UGV_OK);
    check_status("completed", ugv_completed(gpu, 0, &result), UGV_OK);
    CHECK(result == 1);
    check_status("unplace", ugv_unplace(gpu, placement), UGV_OK);
    check_status("destroy_heap", ugv_destroy_heap(gpu, heap), UGV_OK);
    /* The time stands still for whoever does not wait. */
    check_status("now", ugv_now(gpu, &result), UGV_OK);
    check_status("sleep_until", ugv_sleep_until(gpu, result + 5), UGV_OK);
    check_status("now", ugv_now(gpu, &heap), UGV_OK);
    CHECK(heap == result + 5);
}

/* The run is over: no call does anything any more. */
static void all_stopped(const ugv_harness *gpu, const ugv_input *in)
{
    uint64_t result = 7;
#define OVER(call) check_status(#call, call, UGV_STOPPED)
    OVER(ugv_create_heap(gpu, 0, 1 << 24, &result));
    OVER(ugv_destroy_heap(gpu, 1));
    OVER(ugv_place(gpu, 1, 0, 1, &result));
    OVER(ugv_unplace(gpu, 1));
    OVER(ugv_submit(gpu, 0, NULL, 0));
    OVER(ugv_signal(gpu, 0, 1));
    OVER(ugv_wait(gpu, 0, 0));
    OVER(ugv_queue_wait(gpu, 0, 0, 0));
    OVER(ugv_completed(gpu, 0, &result));
    OVER(ugv_copy_zeros(gpu, 0, 1, 0, 1));
    OVER(ugv_free_memory(gpu, 0, &result));
    OVER(ugv_now(gpu, &result));
    OVER(ugv_sleep_until(gpu, 0));
    OVER(ugv_report_slot_allocated(gpu, 1, 1, 0, 1));
    OVER(ugv_report_slot_freed(gpu, 1, 1, 0, 1));
    OVER(ugv_report_heap_created(gpu, 1, 0, 1));
    OVER(ugv_report_heap_destroyed(gpu, 1, 1));
    OVER(ugv_report_resource_ended(gpu, 1));
    OVER(ugv_report_resource_revived(gpu, 1));
    OVER(ugv_report_zeroing_issued(gpu, 0, 1, 0, 1));
    OVER(ugv_report_step_done(gpu, 1));
    OVER(ugv_report_slot_used(gpu, 1, 0, 0, 1, 0));
    OVER(ugv_point(gpu, "a point"));
    if (in) {
        OVER(ugv_log_input(gpu, in));
    }
    OVER(ugv_log_maintenance(gpu));
    OVER(ugv_fail(gpu, "a second message"));
    CHECK(result == 7);
}

/* A thread of the code under test, which knows nothing of the end of the run. */
static void go_on_calling(void *with)
{
    subject *s = (subject *)with;
    int stop = 0;
    while (!stop) {
        uint64_t now;
        ugv_status status = ugv_now(s->gpu, &now);
        CHECK(status == UGV_OK || status == UGV_STOPPED);
        if (status == UGV_STOPPED) {
            all_stopped(s->gpu, NULL);
        }
        mutex_lock(&s->lock);
        s->thread_runs = 1;
        s->stopped_calls += status == UGV_STOPPED;
        stop = s->stop;
        mutex_unlock(&s->lock);
    }
}

/* The subject whose thread is running, and the thread. */
static subject *with_thread;
static thread own_thread;

static mutex creating;
static int created;

static ugv_status create(void *user, const ugv_setup *setup, void **result)
{
    subject *s;
    int first;
    mutex_lock(&creating);
    first = created++ == 0;
    mutex_unlock(&creating);
    if (is("create returns an error") || (first && is("live: create returns an error"))) {
        return UGV_FAILED;
    }
    if (first && is("live: ugv_fail in create")) {
        return ugv_fail(setup->harness, "the books are wrong");
    }
    if (is("ugv_fail in create")) {
        return ugv_fail(setup->harness, "no queue is good enough");
    }
    CHECK(user == &mistake);
    CHECK(setup->struct_bytes == sizeof *setup && setup->harness && setup->queues > 0);
    CHECK(setup->pool_count > 0 && setup->pools[0].name && setup->pools[0].bytes > 0);
    CHECK(strstr(setup->settings, "\"ugv\":1") != NULL);
    s = (subject *)calloc(1, sizeof *s);
    CHECK(s != NULL);
    s->gpu = setup->harness;
    s->queues = setup->queues;
    s->pools = (uint32_t)setup->pool_count;
    s->first = first;
    mutex_init(&s->lock);
    if (strncmp(mistake, "thread: ", 8) == 0 && !with_thread) {
        with_thread = s;
        s->start.run = go_on_calling;
        s->start.with = s;
        own_thread = thread_begin(&s->start);
        wait_until(s, &s->thread_runs);
    }
    *result = s;
    return UGV_OK;
}

static ugv_status input(void *with, const ugv_input *in)
{
    subject *s = (subject *)with;
    CHECK(in->struct_bytes == sizeof *in);
    if (is_first(s, "live: input returns an error")) {
        return UGV_FAILED;
    }
    if (is_first(s, "live: ugv_fail in input")) {
        return ugv_fail(s->gpu, "the books are wrong");
    }
    if (is_first(s, "live: ugv_fail in maintain, input returns first") ||
        is_first(s, "live: ugv_fail in maintain, maintain returns first")) {
        uint64_t now;
        set(s, &s->input_is_open);
        wait_until(s, &s->failed);
        check_status("ugv_now", ugv_now(s->gpu, &now), UGV_STOPPED);
        if (is("live: ugv_fail in maintain, input returns first")) {
            set(s, &s->input_is_over);
        } else {
            return_later();
        }
        return UGV_OK;
    }
    if (is("a lock at ugv_point, input returns first") ||
        is("a lock at ugv_point, maintain returns first")) {
        /* The step that runs meanwhile waits for the lock until the harness gives up. */
        ugv_status status;
        mutex_lock(&s->lock);
        status = ugv_point(s->gpu, "input");
        s->failed = status == UGV_STOPPED;
        mutex_unlock(&s->lock);
        CHECK(status == UGV_OK || status == UGV_STOPPED);
        if (status == UGV_STOPPED && is("a lock at ugv_point, maintain returns first")) {
            wait_until(s, &s->step_is_over);
            return_later();
        }
        return UGV_OK;
    }
    if (is("ugv_fail in a step on another thread") || is("a step on another thread fails")) {
        /* Runs `maintain` if the plan of faults has a switch here. */
        ugv_status status = ugv_point(s->gpu, "input");
        CHECK(status == UGV_OK || status == UGV_STOPPED);
        if (status == UGV_STOPPED) {
            all_stopped(s->gpu, in);
        }
        return UGV_OK;
    }
    if (++s->inputs != 3) {
        return UGV_OK;
    }
    if (is("input returns an error") || is("thread: input returns an error")) {
        return UGV_OUT_OF_MEMORY;
    }
    if (is("input returns a number that is no status")) {
        return 77;
    }
    if (is("ugv_fail in input") || is("thread: ugv_fail")) {
        check_status("ugv_fail", ugv_fail(s->gpu, "the books are wrong"), UGV_STOPPED);
        all_stopped(s->gpu, in);
        return UGV_OK;
    }
    if (is("ugv_fail with a text that is not UTF-8")) {
        ugv_fail(s->gpu, "text with \xff in it");
        return UGV_OK;
    }
    if (is("no harness")) {
        without_a_harness(in);
    }
    if (is("unknown handles") || is("unknown handles, no reports")) {
        unknown_handles(s);
    }
    if (strncmp(mistake, "ugv_", 4) == 0 && strchr(mistake, ':')) {
        check_status(mistake, wrong_call(s->gpu, in), UGV_INVALID);
        all_stopped(s->gpu, in);
    }
    return UGV_OK;
}

static ugv_status maintain(void *with)
{
    subject *s = (subject *)with;
    if (is("ugv_fail in a step on another thread") && s->inputs++ == 0) {
        return ugv_fail(s->gpu, "this step went wrong");
    }
    if (is("a step on another thread fails") ||
        is_first(s, "live: maintain returns an error")) {
        return UGV_FAILED;
    }
    if (is_first(s, "live: ugv_fail in maintain, input returns first") ||
        is_first(s, "live: ugv_fail in maintain, maintain returns first")) {
        ugv_status status;
        wait_until(s, &s->input_is_open);
        status = ugv_fail(s->gpu, "the books are wrong");
        set(s, &s->failed);
        if (is("live: ugv_fail in maintain, input returns first")) {
            wait_until(s, &s->input_is_over);
            return_later();
        }
        return status;
    }
    if (is("a lock at ugv_point, input returns first") ||
        is("a lock at ugv_point, maintain returns first")) {
        int failed;
        uint64_t now;
        ugv_status status;
        mutex_lock(&s->lock);
        failed = s->failed;
        mutex_unlock(&s->lock);
        status = ugv_now(s->gpu, &now);
        check_status("ugv_now", status, failed ? UGV_STOPPED : UGV_OK);
        if (failed && is("a lock at ugv_point, input returns first")) {
            return_later();
        }
        set(s, &s->step_is_over);
        return status;
    }
    return is("maintain returns an error") && ++s->steps == 3 ? UGV_FAILED : UGV_OK;
}

static ugv_status memory(void *with, ugv_memory *figures)
{
    (void)with;
    CHECK(figures->struct_bytes == sizeof *figures);
    return is("memory returns an error") ? UGV_FAILED : UGV_OK;
}

static ugv_status destroy(void *with)
{
    subject *s = (subject *)with;
    if (is("a panic below ugv_completed")) {
        /* Without work, this never ends, and the harness notices it with a panic. */
        uint64_t value;
        ugv_status status;
        do {
            status = ugv_completed(s->gpu, 0, &value);
        } while (status == UGV_OK);
        check_status("ugv_completed", status, UGV_STOPPED);
        all_stopped(s->gpu, NULL);
        return UGV_OK;
    }
    if (is("destroy returns an error") || is_first(s, "live: destroy returns an error")) {
        return UGV_FAILED;
    }
    printf("destroyed\n");
    free(s);
    return UGV_OK;
}

static ugv_status accepts(void *user, const char *config)
{
    CHECK(user == &mistake);
    return strcmp(config, "mine,size=3") == 0 ? UGV_OK : UGV_INVALID;
}

int main(int argc, char **argv)
{
    static const char *configs[] = {"default", "other"};
    static const char *bug_configs[] = {"other"};
    static ugv_bug bugs[1];
    ugv_target target;
    int status;

    CHECK(argc >= 2);
    mistake = argv[1];
    mutex_init(&creating);
    /* A program that ends in an unusual way has said everything until then. */
    setvbuf(stdout, NULL, _IONBF, 0);
    bugs[0].name = "a-bug";
    bugs[0].rule = 1;
    bugs[0].workload = "streaming";
    bugs[0].faults = "late-fence";
    bugs[0].configs = bug_configs;
    bugs[0].config_count = 1;
    memset(&target, 0, sizeof target);
    target.struct_bytes = sizeof target;
    target.version = UGV_VERSION;
    target.name = "bad calls";
    target.configs = configs;
    target.config_count = 2;
    target.bugs = bugs;
    target.bug_count = 1;
    target.user = &mistake;
    target.create = create;
    target.input = input;
    target.maintain = maintain;
    target.memory = memory;
    target.destroy = destroy;

    if (is("target: too small")) {
        target.struct_bytes -= 8;
    } else if (is("target: too large")) {
        target.struct_bytes += 8;
    } else if (is("target: size 0")) {
        target.struct_bytes = 0;
    } else if (is("target: older version")) {
        target.version = UGV_VERSION - 1;
    } else if (is("target: newer version")) {
        target.version = UGV_VERSION + 1;
    } else if (is("target: no name")) {
        target.name = NULL;
    } else if (is("target: name not UTF-8")) {
        target.name = broken_text;
    } else if (is("target: no configs")) {
        target.configs = NULL;
    } else if (is("target: no configs, count 0")) {
        target.configs = NULL;
        target.config_count = 0;
    } else if (is("target: count of configs 0")) {
        target.config_count = 0;
    } else if (is("target: a config is null")) {
        configs[1] = NULL;
    } else if (is("target: config not UTF-8")) {
        configs[1] = broken_text;
    } else if (is("target: no bugs, but a count")) {
        target.bugs = NULL;
    } else if (is("target: no create")) {
        target.create = NULL;
    } else if (is("target: no input")) {
        target.input = NULL;
    } else if (is("target: no maintain")) {
        target.maintain = NULL;
    } else if (is("target: no memory")) {
        target.memory = NULL;
    } else if (is("target: no destroy")) {
        target.destroy = NULL;
    } else if (is("bug: no name")) {
        bugs[0].name = NULL;
    } else if (is("bug: name not UTF-8")) {
        bugs[0].name = broken_text;
    } else if (is("bug: rule 0")) {
        bugs[0].rule = 0;
    } else if (is("bug: rule 6")) {
        bugs[0].rule = 6;
    } else if (is("bug: no workload")) {
        bugs[0].workload = NULL;
    } else if (is("bug: unknown workload")) {
        bugs[0].workload = "nothing-to-do";
    } else if (is("bug: unknown faults")) {
        bugs[0].faults = "bad-luck";
    } else if (is("bug: no configs, but a count")) {
        bugs[0].configs = NULL;
    } else if (is("bug: a config is null")) {
        bug_configs[0] = NULL;
    } else if (is("bug: config not UTF-8")) {
        bug_configs[0] = broken_text;
    } else if (is("accepts")) {
        target.accepts = accepts;
    }
    if (is("no target")) {
        return ugv_main(argc - 1, argv + 1, NULL);
    }
    if (is("no arguments")) {
        return ugv_main(1, (char **)nothing, &target);
    }
    if (is("an argument is null")) {
        argv[argc - 1] = NULL;
    }
    status = ugv_main(argc - 1, argv + 1, &target);
    if (with_thread) {
        /* The run failed long ago. The thread has not noticed anything but UGV_STOPPED. */
        wait_until(with_thread, &with_thread->stopped_calls);
        set(with_thread, &with_thread->stop);
        thread_join(own_thread);
    }
    printf("back in main\n");
    return status;
}
