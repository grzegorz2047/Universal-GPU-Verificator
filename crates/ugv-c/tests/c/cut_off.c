/* A recording that ends too early: cut_off HOW OUT
 *
 *   crash         the program ends without ugv_recorder_close, with records in the queue
 *   write-fails   the function that writes fails in the middle of a block */
#include "ugv_record.h"

#include "system.h"

/* Room for 64 records or a few more. */
static uint64_t memory[UGV_RECORDER_MIN_BYTES / 8];

typedef struct disk {
    FILE *file;
    /* So many bytes fit. */
    size_t room;
} disk;

static int write_disk(void *user, const void *bytes, size_t count)
{
    disk *d = (disk *)user;
    size_t part = count < d->room ? count : d->room;
    d->room -= part;
    if (fwrite(bytes, 1, part, d->file) != part || fflush(d->file) != 0) {
        return -1;
    }
    /* Any number but 0 is a failure, also a positive one. */
    return part == count ? 0 : 1;
}

/* Memory that goes to one resource after the other, each time after the fence. 4 records. */
static void frame(ugv_recorder *r, uint64_t n)
{
    uint64_t t = n * 1000000;
    ugv_record_slot_allocated(r, t, n, 0, 0, 65536);
    ugv_record_submitted(r, t + 1, 0, n, 0);
    ugv_record_fence_completed(r, t + 900000, 0, n, 899999);
    ugv_record_slot_freed(r, t + 900001, n, 0, 0, 65536);
}

int main(int argc, char **argv)
{
    ugv_recorder_config config;
    ugv_recorder *recorder = NULL;
    disk d;
    uint64_t n, dropped;
    int crash;

    CHECK(argc == 3);
    crash = strcmp(argv[1], "crash") == 0;
    d.file = fopen(argv[2], "wb");
    CHECK(d.file != NULL);
    d.room = SIZE_MAX;
    memset(&config, 0, sizeof config);
    config.memory = memory;
    config.memory_bytes = sizeof memory;
    config.settings = "{\"ugv\":1,\"producer\":\"cut-off\",\"contains\":"
                      "[\"allocations\",\"submissions\",\"fences\",\"shutdown\"]}";
    config.write = write_disk;
    config.user = &d;
    CHECK(ugv_recorder_open(&recorder, &config) == UGV_RECORD_OK);
    for (n = 1; n <= 10; n++) {
        frame(recorder, n);
        CHECK(ugv_recorder_flush(recorder) == UGV_RECORD_OK);
    }
    CHECK(ugv_recorder_dropped(recorder) == 0);

    if (crash) {
        /* More than the queue holds. What gets lost here is known only to the numbers. */
        while (ugv_recorder_dropped(recorder) < 100) {
            ugv_record_maintenance(recorder, n * 1000000);
        }
        CHECK(ugv_recorder_flush(recorder) == UGV_RECORD_OK);
        frame(recorder, n + 1);
        CHECK(ugv_recorder_flush(recorder) == UGV_RECORD_OK);
        /* These never arrive. */
        frame(recorder, n + 2);
        _Exit(0);
    }

    /* Two more frames fit, and a part of the third one. */
    d.room = 2 * 4 * 64 + 64 + 10;
    frame(recorder, 11);
    CHECK(ugv_recorder_flush(recorder) == UGV_RECORD_OK);
    for (n = 12; n < 15; n++) {
        frame(recorder, n);
    }
    CHECK(ugv_recorder_flush(recorder) == UGV_RECORD_WRITE_FAILED);
    /* There is room again, but the recording is over. */
    d.room = SIZE_MAX;
    dropped = ugv_recorder_dropped(recorder);
    CHECK(dropped == 12);
    frame(recorder, 15);
    CHECK(ugv_recorder_dropped(recorder) == dropped + 4);
    CHECK(ugv_recorder_flush(recorder) == UGV_RECORD_WRITE_FAILED);
    CHECK(ugv_recorder_close(recorder) == UGV_RECORD_WRITE_FAILED);
    ugv_record_maintenance(recorder, 0);
    CHECK(ugv_recorder_dropped(recorder) == dropped + 5);
    CHECK(ugv_recorder_flush(recorder) == UGV_RECORD_WRITE_FAILED);
    CHECK(d.room == SIZE_MAX);
    return fclose(d.file) == 0 ? 0 : 99;
}
