/* Writes the records of docs/format-examples: every_record NAME SETTINGS OUT */
#include "ugv_record.h"

#include "system.h"

static uint64_t memory[2 * UGV_RECORDER_MIN_BYTES / 8];

static int write_file(void *user, const void *bytes, size_t count)
{
    return fwrite(bytes, 1, count, (FILE *)user) == count ? 0 : -1;
}

/* The time of the records of `every-record` goes up by 1000 from one to the next. */
static uint64_t next_time(void *user)
{
    static uint64_t time;
    (void)user;
    time += 1000;
    return time - 1000;
}

static void every_record(ugv_recorder *r)
{
    static const uint64_t data[5] = {1, 2, 3, 4, UINT64_MAX};
    const uint64_t t = UGV_RECORD_NOW;
    ugv_record_desc desc;
    uint64_t list;

    memset(&desc, 0, sizeof desc);
    desc.bytes = 5000000;
    desc.alignment = 65536;
    desc.kind = UGV_RECORD_OTHER;
    desc.other_kind = 3;
    desc.memory = UGV_RECORD_DEDICATED;
    desc.pool = 1;
    desc.width = 640;
    desc.height = 480;
    desc.depth = 6;
    desc.mips = 9;
    desc.format = 4000000000u;

    ugv_record_resource_created(r, t, 7, &desc);
    ugv_record_range_assigned(r, t, 7, 16384, 5000000);
    ugv_record_covered(r, t, 7, 8);
    ugv_record_uncovered(r, t, 7, 8);
    ugv_record_whole_upload(r, t, 7, 1, 9);
    ugv_record_whole_upload(r, t, 7, 1, 0);
    ugv_record_pinned(r, t, 7);
    ugv_record_unpinned(r, t, 7);
    ugv_record_released(r, t, 7);
    ugv_record_submitted(r, t, 1, 5, 9);
    ugv_record_submitted(r, t, 1, 5, 0);
    ugv_record_fence_completed(r, t, 1, 5, 99);
    ugv_record_out_of_memory(r, t, 1, 1099511627776u);
    ugv_record_maintenance(r, t);
    ugv_record_discarded(r, t, 1, 9);
    ugv_record_discarded(r, t, 1, 0);
    for (list = 9;; list = 0) {
        ugv_record_first_use(r, t, 7, 1, UGV_RECORD_UPLOAD, list);
        ugv_record_first_use(r, t, 7, 1, UGV_RECORD_VIEW, list);
        ugv_record_first_use(r, t, 7, 1, UGV_RECORD_BARRIER, list);
        ugv_record_first_use(r, t, 7, 1, UGV_RECORD_COPY, list);
        if (list == 0) {
            break;
        }
    }
    ugv_record_heap_created(r, t, 3, 1, 16777216);
    ugv_record_slot_allocated(r, t, 7, 3, 65536, 131072);
    ugv_record_zeroing_issued(r, t, 1, 3, 65536, 131072);
    ugv_record_resource_ended(r, t, 7);
    ugv_record_resource_revived(r, t, 7);
    ugv_record_slot_freed(r, t, 7, 3, 65536, 131072);
    ugv_record_heap_destroyed(r, t, 3, 16777216);
    ugv_record_step_done(r, t, 12);
    ugv_record_snapshot(r, t, 1, 2, 3, UINT64_MAX);
    ugv_record_slot_used(r, t, 7, 1, 9, 3, 65536);
    ugv_record_slot_used(r, t, 7, 1, 0, 3, 65536);
    ugv_record_custom(r, t, 40000, 6, data);
    /* Such a type, as if from a later version, is not for others to write. It is dropped. */
    ugv_record_custom(r, 36000, 700, 6, data);
}

static void minimal(ugv_recorder *r)
{
    ugv_record_slot_allocated(r, 0, 1, 0, 0, 65536);
    ugv_record_submitted(r, 1000, 0, 1, 0);
    ugv_record_slot_freed(r, 2000, 1, 0, 0, 65536);
    ugv_record_fence_completed(r, 900000, 0, 1, 899000);
    ugv_record_slot_allocated(r, 950000, 2, 0, 0, 65536);
    ugv_record_slot_freed(r, 960000, 2, 0, 0, 65536);
}

int main(int argc, char **argv)
{
    static char settings[4096];
    ugv_recorder_config config;
    ugv_recorder *recorder = NULL;
    FILE *file;

    CHECK(argc == 4);
    file = fopen(argv[2], "rb");
    CHECK(file != NULL);
    CHECK(fread(settings, 1, sizeof settings - 1, file) > 0);
    fclose(file);

    file = fopen(argv[3], "wb");
    CHECK(file != NULL);
    memset(&config, 0, sizeof config);
    config.memory = memory;
    config.memory_bytes = sizeof memory;
    config.settings = settings;
    config.write = write_file;
    config.now = next_time;
    config.user = file;
    CHECK(ugv_recorder_open(&recorder, &config) == UGV_RECORD_OK);
    if (strcmp(argv[1], "minimal") == 0) {
        minimal(recorder);
        CHECK(ugv_recorder_dropped(recorder) == 0);
    } else {
        every_record(recorder);
#ifdef UGV_RECORD_OFF
        CHECK(recorder == NULL && ugv_recorder_dropped(recorder) == 0);
#else
        CHECK(ugv_recorder_dropped(recorder) == 1);
#endif
    }
    CHECK(ugv_recorder_flush(recorder) == UGV_RECORD_OK);
    CHECK(ugv_recorder_close(recorder) == UGV_RECORD_OK);
    return fclose(file) == 0 ? 0 : 99;
}
