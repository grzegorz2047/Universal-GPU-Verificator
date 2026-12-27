// Code with something that belongs to a thread, and whose destructor takes a lock and calls the
// GPU: thread_ends local|key|fails ARGUMENTS-OF-UGV...
//
// `local` is a `thread_local` object, `key` a key of `pthread_key_create`. The system can call
// these destructors after everything that belongs to a thread in Rust is gone. On Windows, it has a
// lock meanwhile that other threads need to begin and to end. With `fails`, a maintenance step ends
// the run if it comes while such an object is being destroyed.
#include "ugv.h"

#include "system.h"

namespace {

bool with_key = false;
bool fails = false;

struct Subject {
    const ugv_harness *gpu;
    mutex lock;
    uint64_t value;
    // Destructors that have begun. Only one thread runs at a time.
    int ending;

    void signal()
    {
        ugv_lock_wanted(&lock, "books", 0);
        mutex_lock(&lock);
        ugv_signal(gpu, 0, ++value);
        mutex_unlock(&lock);
        ugv_lock_released(&lock);
    }
};

// Gives something back when its thread ends.
struct Kept {
    Subject *subject;
    ~Kept()
    {
        if (subject) {
            subject->ending++;
            subject->signal();
            subject->ending--;
        }
    }
};

thread_local Kept kept = {nullptr};

#ifndef _WIN32
pthread_key_t key;

extern "C" void give_back(void *subject) { static_cast<Subject *>(subject)->signal(); }
#endif

void keep(Subject *subject)
{
    if (with_key) {
#ifndef _WIN32
        pthread_setspecific(key, subject);
#endif
    } else {
        kept.subject = subject;
    }
}

extern "C" {

static ugv_status create(void *, const ugv_setup *setup, void **subject)
{
    Subject *s = new Subject();
    s->gpu = setup->harness;
    mutex_init(&s->lock);
    *subject = s;
    return UGV_OK;
}

static ugv_status input(void *subject, const ugv_input *)
{
    keep(static_cast<Subject *>(subject));
    static_cast<Subject *>(subject)->signal();
    return UGV_OK;
}

static ugv_status maintain(void *subject)
{
    Subject *s = static_cast<Subject *>(subject);
    keep(s);
    if (fails && s->ending > 0) {
        return ugv_fail(s->gpu, "somebody is about to leave");
    }
    return UGV_OK;
}

static ugv_status memory(void *, ugv_memory *) { return UGV_OK; }

static ugv_status destroy(void *subject)
{
    // This thread goes on.
    keep(nullptr);
    delete static_cast<Subject *>(subject);
    return UGV_OK;
}

} // extern "C"

} // namespace

int main(int argc, char **argv)
{
    CHECK(argc > 1);
    with_key = strcmp(argv[1], "key") == 0;
    fails = strcmp(argv[1], "fails") == 0;
#ifdef _WIN32
    CHECK(!with_key);
#else
    CHECK(pthread_key_create(&key, give_back) == 0);
#endif
    const char *configs[] = {"only"};
    ugv_target target = ugv_target();
    target.struct_bytes = sizeof target;
    target.version = UGV_VERSION;
    target.name = "thread-ends";
    target.configs = configs;
    target.config_count = 1;
    target.create = create;
    target.input = input;
    target.maintain = maintain;
    target.memory = memory;
    target.destroy = destroy;
    target.announces_all_locks = 1;
    return ugv_main(argc - 1, argv + 1, &target);
}
