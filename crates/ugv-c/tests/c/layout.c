/* Prints what the compiler makes of the structures and numbers in ugv.h, for a comparison with
 * the side in Rust. */
#include "ugv.h"

#include <stdio.h>

#define SIZE(type) printf(#type " %u\n", (unsigned)sizeof(type))
#define FIELD(type, field) \
    printf(#type "." #field " %u %u\n", (unsigned)offsetof(type, field), \
           (unsigned)sizeof(((type *)0)->field))
#define NUMBER(name) printf(#name " %u\n", (unsigned)(name))

int main(void)
{
    SIZE(ugv_access);
    FIELD(ugv_access, placement);
    FIELD(ugv_access, kind);
    FIELD(ugv_access, reserved);
    SIZE(ugv_input);
    FIELD(ugv_input, struct_bytes);
    FIELD(ugv_input, type);
    FIELD(ugv_input, id);
    FIELD(ugv_input, by);
    FIELD(ugv_input, start);
    FIELD(ugv_input, bytes);
    FIELD(ugv_input, submission);
    FIELD(ugv_input, list);
    FIELD(ugv_input, queue);
    FIELD(ugv_input, use);
    FIELD(ugv_input, alignment);
    FIELD(ugv_input, kind);
    FIELD(ugv_input, other_kind);
    FIELD(ugv_input, memory);
    FIELD(ugv_input, pool);
    FIELD(ugv_input, width);
    FIELD(ugv_input, height);
    FIELD(ugv_input, depth);
    FIELD(ugv_input, mips);
    FIELD(ugv_input, format);
    FIELD(ugv_input, reserved);
    SIZE(ugv_pool);
    FIELD(ugv_pool, name);
    FIELD(ugv_pool, bytes);
    FIELD(ugv_pool, access);
    FIELD(ugv_pool, reserved);
    SIZE(ugv_setup);
    FIELD(ugv_setup, struct_bytes);
    FIELD(ugv_setup, queues);
    FIELD(ugv_setup, harness);
    FIELD(ugv_setup, config);
    FIELD(ugv_setup, bug);
    FIELD(ugv_setup, unit_bytes);
    FIELD(ugv_setup, alignment);
    FIELD(ugv_setup, heap_bytes);
    FIELD(ugv_setup, pools);
    FIELD(ugv_setup, pool_count);
    FIELD(ugv_setup, settings);
    SIZE(ugv_memory);
    FIELD(ugv_memory, struct_bytes);
    FIELD(ugv_memory, reserved);
    FIELD(ugv_memory, heap_bytes);
    FIELD(ugv_memory, dead_bytes);
    FIELD(ugv_memory, free_bytes);
    SIZE(ugv_bug);
    FIELD(ugv_bug, name);
    FIELD(ugv_bug, rule);
    FIELD(ugv_bug, reserved);
    FIELD(ugv_bug, workload);
    FIELD(ugv_bug, faults);
    FIELD(ugv_bug, configs);
    FIELD(ugv_bug, config_count);
    SIZE(ugv_target);
    FIELD(ugv_target, struct_bytes);
    FIELD(ugv_target, version);
    FIELD(ugv_target, name);
    FIELD(ugv_target, configs);
    FIELD(ugv_target, config_count);
    FIELD(ugv_target, bugs);
    FIELD(ugv_target, bug_count);
    FIELD(ugv_target, user);
    FIELD(ugv_target, accepts);
    FIELD(ugv_target, create);
    FIELD(ugv_target, input);
    FIELD(ugv_target, maintain);
    FIELD(ugv_target, memory);
    FIELD(ugv_target, destroy);
    FIELD(ugv_target, records_inputs);
    FIELD(ugv_target, announces_all_locks);
    NUMBER(UGV_VERSION);
    NUMBER(UGV_OK);
    NUMBER(UGV_OUT_OF_MEMORY);
    NUMBER(UGV_FAILED);
    NUMBER(UGV_NOT_SIGNALED);
    NUMBER(UGV_INVALID);
    NUMBER(UGV_STOPPED);
    NUMBER(UGV_TOUCH);
    NUMBER(UGV_READ);
    NUMBER(UGV_WRITE_PART);
    NUMBER(UGV_WRITE_ALL);
    NUMBER(UGV_RESOURCE_CREATED);
    NUMBER(UGV_RANGE_ASSIGNED);
    NUMBER(UGV_COVERED);
    NUMBER(UGV_UNCOVERED);
    NUMBER(UGV_FIRST_USE);
    NUMBER(UGV_WHOLE_UPLOAD);
    NUMBER(UGV_PINNED);
    NUMBER(UGV_UNPINNED);
    NUMBER(UGV_RELEASED);
    NUMBER(UGV_SUBMITTED);
    NUMBER(UGV_DISCARDED);
    NUMBER(UGV_USE_UPLOAD);
    NUMBER(UGV_USE_VIEW);
    NUMBER(UGV_USE_BARRIER);
    NUMBER(UGV_USE_COPY);
    NUMBER(UGV_KIND_TEXTURE);
    NUMBER(UGV_KIND_BUFFER);
    NUMBER(UGV_KIND_OTHER);
    NUMBER(UGV_MEMORY_PLACED);
    NUMBER(UGV_MEMORY_DEDICATED);
    NUMBER(UGV_MEMORY_PAGE_MAPPED);
    NUMBER(UGV_DEVICE_ONLY);
    NUMBER(UGV_CPU_VISIBLE);
    NUMBER(UGV_SHARED);
    return 0;
}
