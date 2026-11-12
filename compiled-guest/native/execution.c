#include "bridge.h"
#include <time.h>

// Entries name immutable code in this loaded library, never guest memory or
// override eligibility. A migrated fiber uses the receiving worker's cache.
typedef struct { uint64_t pc; GuestFn fn; } CodeEntry;
static _Thread_local CodeEntry code_cache[4096];

GuestFn cg_cached_lookup(uint64_t pc) {
    CodeEntry *entry = &code_cache[((pc >> 2) ^ (pc >> 14)) & 4095];
    if (entry->fn && entry->pc == pc) {
        ++cg_frame->counters.lookup_hits;
        return entry->fn;
    }
    ++cg_frame->counters.lookup_misses;
    GuestFn fn = cg_lookup(pc);
    if (fn) *entry = (CodeEntry){pc, fn};
    return fn;
}

void cg_checkpoint(Cpu *cpu) {
    cg_stop_check(cpu);
    ++cg_frame->counters.requested;
    struct timespec now;
    if (clock_gettime(CLOCK_MONOTONIC, &now))
        cg_fault(cpu, "cooperative checkpoint clock failed");
    uint64_t start = (uint64_t)now.tv_sec * UINT64_C(1000000000) + now.tv_nsec;
    if (start < cg_frame->checkpoint_after_ns) return;
    ++cg_frame->counters.actual;
    CgCounters snapshot = cg_frame->counters;
    cg_frame->counters = (CgCounters){0};
    uint64_t remaining = cg_callback(cpu, 7, (uintptr_t)&snapshot, sizeof snapshot);
    if (remaining > 250000) cg_fault(cpu, "invalid cooperative checkpoint grant");
    // Anchor before the callback: scheduling/return time cannot extend a grant.
    cg_frame->checkpoint_after_ns = start + remaining;
}
