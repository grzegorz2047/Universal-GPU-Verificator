/* Looks at each field of every input, and sends each input back:
 * every_input RECORDING LIVE-RECORDING RULES
 *
 * The first run replays RECORDING, prints every field by its name, and keeps the inputs. In a
 * replay, ugv_log_input does nothing. So the second run is one in real time, which logs the kept
 * inputs in the place of its own, and writes them to LIVE-RECORDING. */
#include "ugv.h"

#include "system.h"

static mutex lock;
static ugv_input kept[64];
static size_t count, logged;
static int live, subjects;

typedef struct subject {
    const ugv_harness *gpu;
    /* Both commands build more than one. */
    int first;
} subject;

static ugv_status create(void *user, const ugv_setup *setup, void **result)
{
    subject *s = (subject *)calloc(1, sizeof *s);
    (void)user;
    CHECK(s != NULL);
    s->gpu = setup->harness;
    mutex_lock(&lock);
    s->first = subjects++ == 0;
    mutex_unlock(&lock);
    *result = s;
    return UGV_OK;
}

static void print(const ugv_input *in)
{
    printf("input:");
#define FIELD(name) printf(" " #name "=%llu", (unsigned long long)in->name)
    CHECK(in->struct_bytes == sizeof *in);
    FIELD(type);
    FIELD(id);
    FIELD(by);
    FIELD(start);
    FIELD(bytes);
    FIELD(submission);
    FIELD(list);
    FIELD(queue);
    FIELD(use);
    FIELD(alignment);
    FIELD(kind);
    FIELD(other_kind);
    FIELD(memory);
    FIELD(pool);
    FIELD(width);
    FIELD(height);
    FIELD(depth);
    FIELD(mips);
    FIELD(format);
    FIELD(reserved);
    printf("\n");
}

static ugv_status input(void *with, const ugv_input *in)
{
    subject *s = (subject *)with;
    if (!s->first) {
        return ugv_log_input(s->gpu, in);
    }
    mutex_lock(&lock);
    if (live) {
        const int own = logged < count;
        CHECK(ugv_log_input(s->gpu, own ? &kept[logged] : in) == UGV_OK);
        if (own) {
            logged++;
        }
    } else {
        CHECK(count < sizeof kept / sizeof *kept);
        kept[count++] = *in;
        print(in);
    }
    mutex_unlock(&lock);
    return UGV_OK;
}

static ugv_status maintain(void *with)
{
    ugv_status status;
    mutex_lock(&lock);
    status = ugv_log_maintenance(((subject *)with)->gpu);
    mutex_unlock(&lock);
    return status;
}

static ugv_status memory(void *with, ugv_memory *figures)
{
    (void)with;
    (void)figures;
    return UGV_OK;
}

static ugv_status destroy(void *with)
{
    free(with);
    return UGV_OK;
}

int main(int argc, char **argv)
{
    static const char *configs[] = {"default"};
    char name[] = "every_input", replay[] = "replay", rules[] = "--rules";
    char calibrate[] = "calibrate", no_bugs[] = "--bug-seeds=0", no_seeds[] = "--clean-seeds=0";
    char seconds[] = "--live-seconds=1", recording[] = "--live-recording";
    char *first[5], *second[9];
    ugv_target target;

    CHECK(argc == 4);
    mutex_init(&lock);
    memset(&target, 0, sizeof target);
    target.struct_bytes = sizeof target;
    target.version = UGV_VERSION;
    target.name = "every input";
    target.configs = configs;
    target.config_count = 1;
    target.create = create;
    target.input = input;
    target.maintain = maintain;
    target.memory = memory;
    target.destroy = destroy;
    target.records_inputs = 1;

    first[0] = name;
    first[1] = replay;
    first[2] = argv[1];
    first[3] = rules;
    first[4] = argv[3];
    CHECK(ugv_main(5, first, &target) == 0);

    live = 1;
    subjects = 0;
    second[0] = name;
    second[1] = calibrate;
    second[2] = no_bugs;
    second[3] = no_seeds;
    second[4] = seconds;
    second[5] = rules;
    second[6] = argv[3];
    second[7] = recording;
    second[8] = argv[2];
    /* The status does not matter: the inputs make no sense together. */
    ugv_main(9, second, &target);
    CHECK(count > 0 && logged == count);
    printf("sent back\n");
    return 0;
}
