/* Records from several threads while two others flush, which can get in each other's way:
 *
 *   record_threads THREADS RECORDS-PER-THREAD MEMORY-BYTES PAUSE-MS [OUT [ROOM]]
 *
 * With ROOM, `write` fails after so many bytes, and the count of lost records has to be right.
 * Prints how many records were dropped and how many nanoseconds one took. The numbers in
 * each record depend on each other, so that a torn one is noticed. */
#include "ugv_record.h"

#include "system.h"

#include <inttypes.h>

enum { MOST_THREADS = 8, FLUSHERS = 2 };

typedef struct job {
    ugv_recorder *recorder;
    uint64_t number;
    uint64_t records;
    uint64_t began, ended;
} job;

/* Held until all threads are there. */
static mutex start;
static mutex end;
static int over;
static unsigned pause_ms;
/* `write` fails once it has taken so many bytes. */
static uint64_t room = UINT64_MAX;
static uint64_t taken;

static uint64_t mix(uint64_t x)
{
    x = (x ^ (x >> 31)) * 0x9e3779b97f4a7c15u;
    /* Half of the numbers, so that the end of a slot is a number, too. */
    return (x ^ (x >> 29)) >> 1 | 1;
}

static void record_all(void *with)
{
    job *j = (job *)with;
    uint64_t i;
    mutex_lock(&start);
    mutex_unlock(&start);
    j->began = clock_ns();
    for (i = 0; i < j->records; i++) {
        /* Who and which one, and three numbers that follow from it. */
        uint64_t name = j->number << 32 | i;
        uint64_t a = mix(name), b = mix(a), c = mix(b);
        if (i % 2 == 0) {
            uint64_t data[5];
            data[0] = name;
            data[1] = a;
            data[2] = b;
            data[3] = c;
            data[4] = mix(c);
            ugv_record_custom(j->recorder, i, 40000, (uint32_t)c, data);
        } else {
            ugv_record_slot_allocated(j->recorder, i, name, a, b, c);
        }
    }
    j->ended = clock_ns();
}

static void flush_all(void *with)
{
    ugv_recorder *recorder = (ugv_recorder *)with;
    int last = 0;
    while (!last) {
        ugv_record_status status = ugv_recorder_flush(recorder);
        CHECK(status == UGV_RECORD_OK || status == UGV_RECORD_BUSY
              || (status == UGV_RECORD_WRITE_FAILED && taken >= room));
        if (pause_ms > 0) {
            sleep_ms(pause_ms);
        }
        mutex_lock(&end);
        last = over;
        mutex_unlock(&end);
    }
}

static int write_file(void *user, const void *bytes, size_t count)
{
    CHECK(count <= 4096);
    if (taken >= room) {
        return 1;
    }
    taken += count;
    return !user || fwrite(bytes, 1, count, (FILE *)user) == count ? 0 : -1;
}

int main(int argc, char **argv)
{
    static job jobs[MOST_THREADS];
    static thread_start starts[MOST_THREADS + FLUSHERS];
    thread threads[MOST_THREADS + FLUSHERS];
    ugv_recorder_config config;
    ugv_recorder *recorder = NULL;
    uint64_t count, began, ended, i;
    FILE *file = NULL;

    CHECK(argc >= 5);
    count = strtoull(argv[1], NULL, 10);
    CHECK(count >= 1 && count <= MOST_THREADS);
    pause_ms = (unsigned)atoi(argv[4]);
    if (argc > 5) {
        file = fopen(argv[5], "wb");
        CHECK(file != NULL);
    }
    memset(&config, 0, sizeof config);
    config.memory_bytes = (size_t)strtoull(argv[3], NULL, 10);
    config.memory = malloc(config.memory_bytes);
    config.settings = "{\"ugv\":1,\"records\":{\"test.sum\":40000}}";
    config.write = write_file;
    config.user = file;
    CHECK(ugv_recorder_open(&recorder, &config) == UGV_RECORD_OK);

    /* From here on, only records are written, and each has 64 bytes. */
    taken = 0;
    room = argc > 6 ? strtoull(argv[6], NULL, 10) : room;
    mutex_init(&start);
    mutex_init(&end);
    mutex_lock(&start);
    for (i = 0; i < count + FLUSHERS; i++) {
        if (i < count) {
            jobs[i].recorder = recorder;
            jobs[i].number = i;
            jobs[i].records = strtoull(argv[2], NULL, 10);
            starts[i].run = record_all;
            starts[i].with = &jobs[i];
        } else {
            starts[i].run = flush_all;
            starts[i].with = recorder;
        }
        threads[i] = thread_begin(&starts[i]);
    }
    sleep_ms(20);
    mutex_unlock(&start);
    for (i = 0; i < count; i++) {
        thread_join(threads[i]);
    }
    mutex_lock(&end);
    over = 1;
    mutex_unlock(&end);
    for (i = count; i < count + FLUSHERS; i++) {
        thread_join(threads[i]);
    }
    began = jobs[0].began;
    ended = jobs[0].ended;
    for (i = 0; i < count; i++) {
        began = jobs[i].began < began ? jobs[i].began : began;
        ended = jobs[i].ended > ended ? jobs[i].ended : ended;
    }
    printf("%" PRIu64 " %.1f\n", ugv_recorder_dropped(recorder),
           (double)(ended - began) / (double)jobs[0].records);
    if (argc > 6) {
        /* With a small queue, there may still be room. Now nobody else records any more, so all
         * that `write` did not take is known to be lost. */
        uint64_t total = count * jobs[0].records;
        while (ugv_recorder_flush(recorder) != UGV_RECORD_WRITE_FAILED) {
            ugv_record_step_done(recorder, 0, total++);
        }
        CHECK(ugv_recorder_dropped(recorder) + taken / 64 == total);
        CHECK(ugv_recorder_close(recorder) == UGV_RECORD_WRITE_FAILED);
    } else {
        CHECK(ugv_recorder_close(recorder) == UGV_RECORD_OK);
    }
    free(config.memory);
    return file && fclose(file) != 0 ? 99 : 0;
}
