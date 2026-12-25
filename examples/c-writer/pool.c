/*
 * A small texture pool in C that writes a recording for ugv, with nothing but
 * the standard library. docs/FORMAT.md describes the text form used here.
 *
 *   cc -std=c99 -o pool pool.c
 *   ./pool good.jsonl
 *   ./pool bad.jsonl early-reuse
 *   ugv judge good.jsonl
 *
 * The pool splits one heap into blocks of equal size and gives a block out again
 * once the fence of the last frame that used it has passed. With "early-reuse" it
 * forgets to wait. The GPU is simulated: a frame is finished two frames later.
 */
#include <inttypes.h>
#include <stdio.h>
#include <string.h>

#define UNIT 65536u
#define BLOCKS 64
#define TEXTURES 24
#define FRAMES 300
#define FRAME_NS 16000000u
#define GPU_FRAMES 2

/* ---- The recording: one function for each type of record that is needed. ---- */

static FILE *out;
static uint64_t now_ns, records;

static void begin(const char *type) {
    fprintf(out, "{\"t\":%" PRIu64 ",\"type\":\"%s\"", now_ns, type);
    records++;
}

static void field(const char *name, uint64_t value) {
    fprintf(out, ",\"%s\":%" PRIu64, name, value);
}

static void end(void) { fputs("}\n", out); }

static void record_slot(const char *type, uint64_t resource, uint64_t block) {
    begin(type);
    field("resource", resource);
    field("heap", 0);
    field("offset", block * UNIT);
    field("bytes", UNIT);
    end();
}

static void record_heap(const char *type) {
    begin(type);
    field("heap", 0);
    field("bytes", (uint64_t)BLOCKS * UNIT);
    end();
}

static void record_submitted(uint64_t frame) {
    begin("submitted");
    field("queue", 0);
    field("submission", frame);
    end();
}

static void record_fence(uint64_t frame) {
    begin("fence-completed");
    field("queue", 0);
    field("submission", frame);
    field("delay_ns", (uint64_t)GPU_FRAMES * FRAME_NS);
    end();
}

/* ---- The pool, as it could be in any program. ---- */

struct block {
    int in_use;
    uint64_t last_frame; /* the last frame that used the block, 0 for none */
};

static struct block blocks[BLOCKS];
static uint64_t finished; /* the last frame that the GPU has finished */
static int early_reuse;

static int allocate(uint64_t resource) {
    for (int i = 0; i < BLOCKS; i++) {
        if (blocks[i].in_use) continue;
        if (!early_reuse && blocks[i].last_frame > finished) continue;
        blocks[i].in_use = 1;
        record_slot("slot-allocated", resource, (uint64_t)i);
        return i;
    }
    return -1;
}

static void release(uint64_t resource, int block) {
    blocks[block].in_use = 0;
    record_slot("slot-freed", resource, (uint64_t)block);
}

/* ---- A program that uses it: every frame, one texture is replaced. ---- */

int main(int argc, char **argv) {
    struct { uint64_t resource; int block; } textures[TEXTURES];
    uint64_t next = 1;

    if (argc < 2) {
        fprintf(stderr, "usage: %s FILE [early-reuse]\n", argv[0]);
        return 2;
    }
    early_reuse = argc > 2 && strcmp(argv[2], "early-reuse") == 0;
    out = fopen(argv[1], "wb");
    if (!out) {
        perror(argv[1]);
        return 2;
    }

    fprintf(out,
            "{\"ugv\":1,\"producer\":\"c-writer\",\"unit_bytes\":%u,\"alignment\":%u,"
            "\"heap_bytes\":%u,\"queues\":[\"main\"],\"contains\":[\"allocations\","
            "\"submissions\",\"fences\",\"heaps\",\"shutdown\"]}\n",
            UNIT, UNIT, BLOCKS * UNIT);
    record_heap("heap-created");
    for (int i = 0; i < TEXTURES; i++) {
        textures[i].resource = next;
        textures[i].block = allocate(next++);
    }
    for (uint64_t frame = 1; frame <= FRAMES; frame++) {
        int old = (int)(frame % TEXTURES);
        now_ns += FRAME_NS;
        if (frame > GPU_FRAMES) {
            /* First the record, then whatever happens because of it. */
            record_fence(frame - GPU_FRAMES);
            finished = frame - GPU_FRAMES;
        }
        release(textures[old].resource, textures[old].block);
        textures[old].resource = next;
        textures[old].block = allocate(next++);
        if (textures[old].block < 0) {
            fprintf(stderr, "the pool is too small\n");
            return 1;
        }
        for (int i = 0; i < TEXTURES; i++) blocks[textures[i].block].last_frame = frame;
        record_submitted(frame);
        /* A record type of our own. ugv keeps it and skips it. */
        begin("c-writer.frame");
        field("number", frame);
        end();
    }
    for (uint64_t frame = FRAMES - GPU_FRAMES + 1; frame <= FRAMES; frame++) {
        now_ns += FRAME_NS;
        record_fence(frame);
    }
    for (int i = 0; i < TEXTURES; i++) release(textures[i].resource, textures[i].block);
    record_heap("heap-destroyed");

    fprintf(out, "{\"type\":\"end\",\"records\":%" PRIu64 ",\"dropped\":0}\n", records);
    if (fclose(out) != 0) {
        perror(argv[1]);
        return 2;
    }
    return 0;
}
