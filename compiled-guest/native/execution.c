#include "bridge.h"
#include "fp_env.h"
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

int cg_overridden(uint64_t pc) {
    // The active C continuation owns this immutable override list. Nested
    // entries have separate caches; fiber rebind discards every old verdict.
    CgFrame *frame = cg_frame;
    CgOverrideEntry *entry = &frame->override_cache[((pc >> 2) ^ (pc >> 10)) & 63];
    if (entry->kind && entry->pc == pc) return entry->kind == 2;
    const CgCall *call = frame->call;
    size_t lo = 0, hi = call->override_count;
    while (lo < hi) {
        size_t mid = lo + (hi - lo) / 2;
        if (call->overrides[mid] < pc) lo = mid + 1;
        else hi = mid;
    }
    int found = lo < call->override_count && call->overrides[lo] == pc;
    *entry = (CgOverrideEntry){pc, found ? 2 : 1};
    return found;
}

// The caller's private Cpu registers need not be published yet. This probe
// cannot call the host, fault, unwind or switch fibers. False requires the
// ordinary fully published dispatch before any guest target executes.
int cg_native_leaf_admit(uint64_t pc) {
    CgFrame *frame = cg_frame;
    if (atomic_load_explicit(frame->call->stop, memory_order_relaxed) ||
        !frame->checkpoint_after_ns || frame->native_leaf_clock_failed)
        return 0;
    struct timespec now;
    if (clock_gettime(CLOCK_MONOTONIC, &now)) {
        // Preserve this failure for the ordinary boundary after publication.
        frame->native_leaf_clock_failed = 1;
        return 0;
    }
    uint64_t at = (uint64_t)now.tv_sec * UINT64_C(1000000000) + now.tv_nsec;
    if (at >= frame->checkpoint_after_ns || pc == CG_RET_HOST ||
        (pc >= UINT64_C(0x7020000000) && pc < UINT64_C(0x7020100000)) ||
        cg_overridden(pc))
        return 0;
    ++frame->counters.requested;
    return 1;
}

static int checkpoint_due(Cpu *cpu, uint64_t *start) {
    cg_stop_check(cpu);
    ++cg_frame->counters.requested;
    if (cg_frame->native_leaf_clock_failed)
        cg_fault(cpu, "cooperative checkpoint clock failed");
    struct timespec now;
    if (clock_gettime(CLOCK_MONOTONIC, &now))
        cg_fault(cpu, "cooperative checkpoint clock failed");
    *start = (uint64_t)now.tv_sec * UINT64_C(1000000000) + now.tv_nsec;
    return *start >= cg_frame->checkpoint_after_ns;
}

// A successful provider reads only the original live scheduler capability.
// It cannot enter Rust callbacks, guest code or the scheduler. Keep the guest
// FP environment installed; every declined service takes the full old path.
int cg_try_service(Cpu *cpu, uint32_t imm) {
    CgLeaseService service = cg_frame->lease_service;
    if (!service || (imm != 0x0b && imm != 0x10)) return 0;
    cg_stop_check(cpu);
    if (cg_frame->native_leaf_clock_failed) return 0;
    struct timespec now;
    if (clock_gettime(CLOCK_MONOTONIC, &now)) return 0;
    uint64_t start = (uint64_t)now.tv_sec * UINT64_C(1000000000) + now.tv_nsec;
    CgServiceLease receipt = service(cg_frame->call->context, imm, cpu->x[0], cpu->pc);
    if (!receipt.remaining_ns) return 0;
    if (receipt.remaining_ns > 250000)
        cg_fault(cpu, "invalid cooperative service grant");
    cpu->x[0] = receipt.value;
    ++cg_frame->counters.svc;
    // The earlier C timestamp makes this no later than the provider's live
    // horizon. Returning from the probe cannot manufacture additional time.
    cg_frame->checkpoint_after_ns = start + receipt.remaining_ns;
    return 1;
}

void cg_checkpoint(Cpu *cpu) {
    uint64_t start;
    if (!checkpoint_due(cpu, &start)) return;
    ++cg_frame->counters.actual;
    CgCounters snapshot = cg_frame->counters;
    cg_frame->counters = (CgCounters){0};
    uint64_t remaining = cg_callback(cpu, 7, (uintptr_t)&snapshot, sizeof snapshot);
    if (remaining > 250000) cg_fault(cpu, "invalid cooperative checkpoint grant");
    // Anchor before the callback: scheduling/return time cannot extend a grant.
    cg_frame->checkpoint_after_ns = start + remaining;
}

// Called from Rust between the two logical callbacks. Install the valid grant
// before any nested entry or deferred fiber switch. No C unwind may cross Rust.
static uint32_t prepare_host_call(CgDispatch *dispatch) {
    cg_frame->checkpoint_after_ns = dispatch->start_ns + dispatch->remaining_ns;
    uint32_t stop = atomic_load_explicit(cg_frame->call->stop, memory_order_relaxed);
    cg_host_fp();
    return stop;
}

int cg_checkpoint_host_call(Cpu *cpu, uint64_t address) {
    uint64_t start;
    if (!checkpoint_due(cpu, &start)) {
        CgRecorderService service = cg_frame->recorder_service;
        CgRecorderReceipt recorded = service ?
            service(cg_frame->call->context, cpu, address) : (CgRecorderReceipt){0};
        if (recorded.result) {
            if (recorded.result > 2 || recorded.reserved || recorded.remaining_ns > 250000)
                cg_fault(cpu, "invalid recorder service result");
            ++cg_frame->counters.host_calls;
            if (recorded.result == 2 || !recorded.remaining_ns) {
                // The setter already completed. Only the original post-call
                // rendezvous remains; dispatching the SDK call would replay it.
                ++cg_frame->counters.actual;
                cg_frame->checkpoint_after_ns = 0;
                uint64_t remaining = cg_callback(cpu, 11, 0, 0);
                if (remaining > 250000)
                    cg_fault(cpu, "invalid cooperative recorder grant");
                cg_frame->checkpoint_after_ns = start + remaining;
            } else {
                uint64_t end = start + recorded.remaining_ns;
                if (end < cg_frame->checkpoint_after_ns)
                    cg_frame->checkpoint_after_ns = end;
            }
            return 1;
        }
        cg_callback(cpu, 1, address, 0);
        return 1;
    }
    ++cg_frame->counters.actual;
    CgDispatch dispatch = {
        .counters = cg_frame->counters,
        .start_ns = start,
        .remaining_ns = UINT64_MAX,
        .address = address,
        .prepare = prepare_host_call,
    };
    cg_frame->counters = (CgCounters){0};
    cg_callback(cpu, 9, (uintptr_t)&dispatch, sizeof dispatch);
    // A checkpoint can change Cpu.pc. Resolution then continues in C without
    // executing a stale host address or repeating the successful checkpoint.
    return dispatch.dispatched;
}
