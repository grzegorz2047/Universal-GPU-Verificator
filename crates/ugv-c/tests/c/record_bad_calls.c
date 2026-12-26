/* Calls of the recorder that are wrong, or that come at a bad moment:
 *
 *   record_bad_calls                      checks them
 *   record_bad_calls settings TEXT OUT    writes a recording with these settings
 *   record_bad_calls values OUT           writes a recording with calls whose values are wrong */
#include "ugv_record.h"

#include "system.h"

static uint64_t memory[8 * UGV_RECORDER_MIN_BYTES / 8];
static size_t written, writes, taken;
static ugv_recorder *recorder;
static ugv_record_status other_flush;
static int flush_while_writing;
/* Fails from this call of `write` on, counted from 1. 0 for never. */
static size_t fail_at;

static void flush(void *with)
{
    (void)with;
    other_flush = ugv_recorder_flush(recorder);
}

static int count_bytes(void *user, const void *bytes, size_t count)
{
    CHECK(user == &written && bytes != NULL && count > 0 && count <= 4096);
    if (flush_while_writing) {
        thread_start start;
        flush_while_writing = 0;
        start.run = flush;
        start.with = NULL;
        thread_join(thread_begin(&start));
    }
    written += count;
    if (fail_at != 0 && ++writes >= fail_at) {
        return 1;
    }
    taken += count;
    return 0;
}

static ugv_recorder_config good(void)
{
    ugv_recorder_config config;
    memset(&config, 0, sizeof config);
    config.memory = memory;
    config.memory_bytes = UGV_RECORDER_MIN_BYTES;
    config.write = count_bytes;
    config.user = &written;
    return config;
}

/* `config` is refused, and nothing is written. */
static void refused(const ugv_recorder_config *config)
{
    ugv_recorder *none = NULL;
    written = 0;
    CHECK(ugv_recorder_open(&none, config) == UGV_RECORD_INVALID);
    CHECK(none == NULL && written == 0);
}

static void wrong_beginnings(void)
{
    static const char *const no_objects[] = {"", " ", "[]", " 1", "\"ugv\"", "null", "x{}"};
    ugv_recorder_config config = good();
    size_t i;

    refused(NULL);
    CHECK(ugv_recorder_open(NULL, &config) == UGV_RECORD_INVALID);
    config.memory = NULL;
    refused(&config);
    config = good();
    config.write = NULL;
    refused(&config);
    config = good();
    config.memory_bytes = 0;
    refused(&config);
    config.memory_bytes = UGV_RECORDER_MIN_BYTES - 1;
    refused(&config);
    for (i = 0; i < sizeof no_objects / sizeof *no_objects; i++) {
        config = good();
        config.settings = no_objects[i];
        refused(&config);
    }
    config = good();
    fail_at = 1;
    CHECK(ugv_recorder_open(&recorder, &config) == UGV_RECORD_WRITE_FAILED);
    fail_at = 0;
}

/* A recording with these settings in a file. Whether they are right shows when it is read. */
static int write_file(void *user, const void *bytes, size_t count)
{
    return fwrite(bytes, 1, count, (FILE *)user) == count ? 0 : 1;
}

static FILE *open_file(const char *settings, const char *out)
{
    ugv_recorder_config config = good();
    FILE *file = fopen(out, "wb");
    CHECK(file != NULL);
    config.memory_bytes = sizeof memory;
    config.settings = settings;
    config.write = write_file;
    config.user = file;
    CHECK(ugv_recorder_open(&recorder, &config) == UGV_RECORD_OK);
    return file;
}

static void close_file(FILE *file)
{
    CHECK(ugv_recorder_close(recorder) == UGV_RECORD_OK);
    CHECK(fclose(file) == 0);
}

/* Puts a number into an enumeration that does not have it. A cast would be a warning in C++. */
#define FORCE(to, number)                    \
    do {                                     \
        const int forced = (number);         \
        memcpy(&(to), &forced, sizeof forced); \
    } while (0)

/* Prints how many records were dropped, one for each wrong value. */
static void wrong_values(const char *out)
{
    static const uint64_t data[5] = {0, 0, 0, 0, 0};
    static const uint64_t numbers[] = {0, 1, 1023, 1024, 4096, UINT32_MAX, UINT64_MAX};
    enum { NUMBERS = sizeof numbers / sizeof *numbers };
    ugv_recorder *r;
    ugv_record_desc desc, bad;
    FILE *file = open_file(NULL, out);
    ugv_record_use use;
    uint64_t wrong = 0, before;
    size_t i, j;
    int missed = 0;
    r = recorder;
    memset(&desc, 0, sizeof desc);
    desc.bytes = 1;

/* This call is dropped and counted, and the next one is not. */
#define WRONG(call)                                      \
    do {                                                 \
        before = ugv_recorder_dropped(r);                \
        call;                                            \
        if (ugv_recorder_dropped(r) != before + 1) {     \
            fprintf(stderr, "not dropped: %s\n", #call); \
            missed = 1;                                  \
        }                                                \
        ugv_record_step_done(r, 0, ++wrong);             \
    } while (0)

    ugv_record_step_done(r, 0, 0);
    FORCE(use, 4);
    WRONG(ugv_record_first_use(r, 0, 1, 0, use, 0));
    FORCE(use, 9);
    WRONG(ugv_record_first_use(r, 0, 1, 0, use, 0));
    WRONG(ugv_record_resource_created(r, 0, 1, NULL));
    bad = desc;
    FORCE(bad.kind, 3);
    WRONG(ugv_record_resource_created(r, 0, 1, &bad));
    FORCE(bad.kind, 7);
    WRONG(ugv_record_resource_created(r, 0, 1, &bad));
    bad = desc;
    FORCE(bad.memory, 3);
    WRONG(ugv_record_resource_created(r, 0, 1, &bad));
    WRONG(ugv_record_custom(r, 0, 40000, 0, NULL));
    WRONG(ugv_record_custom(r, 0, 0, 0, data));
    WRONG(ugv_record_custom(r, 0, 3, 0, data));
    WRONG(ugv_record_custom(r, 0, 32767, 0, data));
    WRONG(ugv_record_slot_allocated(r, 0, 1, 1, 0, 0));
    WRONG(ugv_record_slot_allocated(r, 0, 1, 1, UINT64_MAX, 1));
    WRONG(ugv_record_slot_freed(r, 0, 1, 1, 1, UINT64_MAX));
    WRONG(ugv_record_zeroing_issued(r, 0, 0, 1, UINT64_MAX, UINT64_MAX));
    WRONG(ugv_record_range_assigned(r, 0, 1, UINT64_MAX, 1));
    WRONG(ugv_record_first_use(r, 0, 1, 1024, UGV_RECORD_VIEW, 0));
    WRONG(ugv_record_whole_upload(r, 0, 1, 1024, 0));
    WRONG(ugv_record_submitted(r, 0, 1024, 1, 0));
    WRONG(ugv_record_fence_completed(r, 0, UINT32_MAX, 1, 0));
    WRONG(ugv_record_discarded(r, 0, 1024, 0));
    WRONG(ugv_record_zeroing_issued(r, 0, 1024, 1, 0, 1));
    WRONG(ugv_record_slot_used(r, 0, 1, 1024, 0, 1, 0));
    /* This recorder has no function for the time. */
    WRONG(ugv_record_maintenance(r, UGV_RECORD_NOW));
    printf("%d\n", (int)wrong);

    /* Whatever the numbers are, they are dropped, or the recording can be read. */
    for (i = 0; i < NUMBERS; i++) {
        uint64_t n = numbers[i];
        uint32_t small_n = (uint32_t)n;
        ugv_record_covered(r, 0, n, n);
        ugv_record_uncovered(r, 0, n, n);
        ugv_record_pinned(r, 0, n);
        ugv_record_unpinned(r, 0, n);
        ugv_record_released(r, 0, n);
        ugv_record_resource_ended(r, 0, n);
        ugv_record_resource_revived(r, 0, n);
        ugv_record_step_done(r, 0, n);
        ugv_record_snapshot(r, 0, n, n, n, n);
        ugv_record_heap_destroyed(r, 0, n, n);
        ugv_record_heap_created(r, 0, n, 0, n);
        ugv_record_out_of_memory(r, 0, 0, n);
        ugv_record_submitted(r, 0, small_n, n, n);
        ugv_record_fence_completed(r, 0, small_n, n, n);
        ugv_record_whole_upload(r, 0, n, small_n, n);
        ugv_record_discarded(r, 0, small_n, n);
        ugv_record_custom(r, 0, (uint16_t)n, small_n, numbers);
        bad.kind = (ugv_record_kind)(n % 3);
        bad.memory = (ugv_record_memory)(n % 3);
        bad.bytes = bad.alignment = n;
        bad.other_kind = bad.width = bad.height = bad.depth = bad.format = small_n;
        bad.mips = (uint8_t)n;
        ugv_record_resource_created(r, 0, n, &bad);
        for (j = 0; j < NUMBERS; j++) {
            uint64_t m = numbers[j];
            FORCE(use, (int)(m & 0x7fffffff));
            ugv_record_first_use(r, 0, n, small_n, use, m);
            ugv_record_range_assigned(r, 0, n, n, m);
            ugv_record_slot_allocated(r, 0, n, n, n, m);
            ugv_record_slot_freed(r, 0, n, n, n, m);
            ugv_record_zeroing_issued(r, 0, small_n, n, n, m);
            ugv_record_slot_used(r, 0, n, small_n, m, n, m);
        }
        CHECK(ugv_recorder_flush(r) == UGV_RECORD_OK);
    }
    /* So that the reader sees all gaps. */
    ugv_record_step_done(r, 0, 0);
    close_file(file);
    CHECK(!missed);
}

/* All that `write` does not take counts as dropped, whenever it fails. */
static void lost_after_a_failed_write(void)
{
    static const size_t queued[] = {1, 20, 63, 64, 65, 100, 128, 200};
    ugv_recorder_config config = good();
    size_t i, n, more, fail, closes;
    config.memory_bytes = sizeof memory;
    for (i = 0; i < sizeof queued / sizeof *queued; i++) {
        for (fail = 1; fail <= 5; fail++) {
            for (closes = 0; closes < 2; closes++) {
                ugv_record_status expected = UGV_RECORD_WRITE_FAILED, status;
                int close_failed;
                fail_at = 0;
                CHECK(ugv_recorder_open(&recorder, &config) == UGV_RECORD_OK);
                writes = taken = 0;
                fail_at = fail;
                for (n = 0; n < queued[i]; n++) {
                    ugv_record_step_done(recorder, 0, n);
                }
                CHECK(ugv_recorder_dropped(recorder) == 0);
                status = closes ? ugv_recorder_close(recorder) : ugv_recorder_flush(recorder);
                if (writes < fail) {
                    /* It has not come to that. */
                    CHECK(status == UGV_RECORD_OK && ugv_recorder_dropped(recorder) == 0);
                    continue;
                }
                CHECK(status == expected);
                /* In a close, only the end may be missing, which is no record. */
                close_failed = closes && taken / 64 == queued[i];
                CHECK(ugv_recorder_dropped(recorder) == queued[i] - taken / 64);
                CHECK(close_failed || taken / 64 < queued[i]);
                for (more = 1; more <= 5; more++) {
                    ugv_record_step_done(recorder, 0, n);
                    CHECK(ugv_recorder_dropped(recorder) == queued[i] - taken / 64 + more);
                }
                CHECK(ugv_recorder_flush(recorder) == expected);
                CHECK(ugv_recorder_close(recorder) == expected);
                ugv_record_step_done(recorder, 0, n);
                CHECK(ugv_recorder_flush(recorder) == expected);
                CHECK(ugv_recorder_dropped(recorder) == queued[i] - taken / 64 + 6);
                /* Nobody has asked `write` again. */
                CHECK(writes == fail);
            }
        }
    }
    /* As the header has it, in numbers. */
    fail_at = 0;
    CHECK(ugv_recorder_open(&recorder, &config) == UGV_RECORD_OK);
    writes = 0;
    fail_at = 1;
    for (n = 0; n < 20; n++) {
        ugv_record_maintenance(recorder, 0);
    }
    CHECK(ugv_recorder_flush(recorder) == UGV_RECORD_WRITE_FAILED);
    for (n = 0; n < 5; n++) {
        ugv_record_maintenance(recorder, 0);
    }
    CHECK(ugv_recorder_dropped(recorder) == 25);
    fail_at = 0;
}

static void no_recorder(void)
{
    static const uint64_t data[5] = {0, 0, 0, 0, 0};
    ugv_record_desc desc;
    memset(&desc, 0, sizeof desc);
    CHECK(ugv_recorder_flush(NULL) == UGV_RECORD_INVALID);
    CHECK(ugv_recorder_close(NULL) == UGV_RECORD_INVALID);
    CHECK(ugv_recorder_dropped(NULL) == 0);
    ugv_record_resource_created(NULL, 0, 1, &desc);
    ugv_record_range_assigned(NULL, 0, 1, 0, 1);
    ugv_record_covered(NULL, 0, 1, 2);
    ugv_record_uncovered(NULL, 0, 1, 2);
    ugv_record_first_use(NULL, 0, 1, 0, UGV_RECORD_VIEW, 0);
    ugv_record_whole_upload(NULL, 0, 1, 0, 0);
    ugv_record_pinned(NULL, 0, 1);
    ugv_record_unpinned(NULL, 0, 1);
    ugv_record_released(NULL, 0, 1);
    ugv_record_submitted(NULL, 0, 0, 1, 0);
    ugv_record_fence_completed(NULL, 0, 0, 1, 0);
    ugv_record_out_of_memory(NULL, 0, 0, 1);
    ugv_record_maintenance(NULL, UGV_RECORD_NOW);
    ugv_record_discarded(NULL, 0, 0, 0);
    ugv_record_slot_allocated(NULL, 0, 1, 1, 0, 1);
    ugv_record_slot_freed(NULL, 0, 1, 1, 0, 1);
    ugv_record_heap_created(NULL, 0, 1, 0, 1);
    ugv_record_heap_destroyed(NULL, 0, 1, 1);
    ugv_record_resource_ended(NULL, 0, 1);
    ugv_record_resource_revived(NULL, 0, 1);
    ugv_record_zeroing_issued(NULL, 0, 0, 1, 0, 1);
    ugv_record_step_done(NULL, 0, 1);
    ugv_record_snapshot(NULL, 0, 1, 1, 0, 0);
    ugv_record_slot_used(NULL, 0, 1, 0, 0, 1, 0);
    ugv_record_custom(NULL, 0, 40000, 0, data);
}

/* The memory can begin anywhere, and nothing outside of it is touched. */
static void any_alignment(void)
{
    static unsigned char room[UGV_RECORDER_MIN_BYTES + 32];
    size_t shift, i;
    for (shift = 0; shift < 16; shift++) {
        ugv_recorder_config config = good();
        memset(room, 0xa5, sizeof room);
        config.memory = room + shift;
        CHECK(ugv_recorder_open(&recorder, &config) == UGV_RECORD_OK);
        for (i = 0; i < 1000; i++) {
            ugv_record_maintenance(recorder, i);
        }
        CHECK(ugv_recorder_dropped(recorder) > 0 && ugv_recorder_dropped(recorder) < 1000);
        CHECK(ugv_recorder_close(recorder) == UGV_RECORD_OK);
        for (i = 0; i < shift; i++) {
            CHECK(room[i] == 0xa5);
        }
        for (i = shift + UGV_RECORDER_MIN_BYTES; i < sizeof room; i++) {
            CHECK(room[i] == 0xa5);
        }
    }
}

static void two_flushes_and_the_end(void)
{
    ugv_recorder_config config = good();
    size_t before;
    CHECK(ugv_recorder_open(&recorder, &config) == UGV_RECORD_OK);
    ugv_record_maintenance(recorder, 0);
    other_flush = UGV_RECORD_OK;
    flush_while_writing = 1;
    CHECK(ugv_recorder_flush(recorder) == UGV_RECORD_OK);
    CHECK(flush_while_writing == 0 && other_flush == UGV_RECORD_BUSY);
    /* That was all. */
    before = written;
    CHECK(ugv_recorder_flush(recorder) == UGV_RECORD_OK && written == before);

    CHECK(ugv_recorder_close(recorder) == UGV_RECORD_OK);
    CHECK(written > before);
    before = written;
    CHECK(ugv_recorder_close(recorder) == UGV_RECORD_CLOSED);
    CHECK(ugv_recorder_flush(recorder) == UGV_RECORD_CLOSED);
    CHECK(ugv_recorder_dropped(recorder) == 0);
    ugv_record_maintenance(recorder, 0);
    ugv_record_step_done(recorder, 0, 1);
    CHECK(ugv_recorder_dropped(recorder) == 2);
    CHECK(written == before);
}

int main(int argc, char **argv)
{
    if (argc == 4) {
        FILE *file = open_file(argv[2], argv[3]);
        ugv_record_maintenance(recorder, 0);
        close_file(file);
        return 0;
    }
    if (argc == 3) {
        wrong_values(argv[2]);
        return 0;
    }
    wrong_beginnings();
    no_recorder();
    any_alignment();
    two_flushes_and_the_end();
    lost_after_a_failed_write();
    return 0;
}
