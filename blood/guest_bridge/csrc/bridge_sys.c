// Machine/OS/TLS ABI boundary for the Blood guest execution bridge.
// Policy, dispatch, checkpoints, fibers, jumps, and patches live in Blood.

#define _GNU_SOURCE
#include <stdatomic.h>
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <time.h>
#include <unistd.h>

// ---- ABI layout guards (must match abi.blood, frame.blood, fiber.blood) ----

typedef struct {
    uint64_t value;
    uint64_t op;
} BridgeAction;

typedef struct {
    uint64_t value;
    uint64_t remaining_ns;
} BridgeServiceLease;

typedef struct {
    uint64_t remaining_ns;
    uint32_t result;
    uint32_t reserved;
} BridgeRecorderReceipt;

typedef struct {
    uint64_t ordinary;
    uint64_t recorder;
} BridgeHostCallSlot;

typedef struct {
    uint64_t pc;
    uint64_t entry;
} BridgeCodeEntry;

typedef struct {
    BridgeCodeEntry entries[4096];
} BridgeCodeCache;

typedef struct {
    uint64_t count;
    const uint64_t *pcs;
    const uint64_t *functions;
} BridgeEntryTable;

_Static_assert(sizeof(BridgeAction) == 16, "Action");
_Static_assert(sizeof(BridgeServiceLease) == 16, "ServiceLease");
_Static_assert(sizeof(BridgeRecorderReceipt) == 16, "RecorderReceipt");
_Static_assert(sizeof(BridgeHostCallSlot) == 16, "HostCallSlot");
_Static_assert(sizeof(BridgeCodeCache) == 4096 * 16, "CodeCache");
_Static_assert(sizeof(BridgeEntryTable) == 24, "EntryTable");

// ---- External symbols provided by image.o and gateway.o at final DSO link ----
// Marked weak so `blood test guest_bridge` (standalone test binary without
// image.o/gateway.o) also links cleanly! In the final DSO, strong definitions
// in image.o and gateway.o override these automatically.

__attribute__((weak)) extern const uint8_t cg_image_descriptor[];
__attribute__((weak)) extern const uint8_t cg_image_patch_table[];
__attribute__((weak)) extern const BridgeEntryTable cg_image_entries;
__attribute__((weak)) extern uint8_t rt_patch_on[];
__attribute__((weak)) extern void bridge_stack_entry(void);

// ---- Single thread-local block (1 __tls_get_addr instead of 5) ----

typedef struct {
    void *current_frame;
    void *base_frame;
    void *current_fiber;
    void *leaving_fiber;
    void *base_sp;
    BridgeCodeCache code_cache;
} BridgeTls;

static __thread BridgeTls tls;

uint64_t zg_br_current_frame(void) { return (uint64_t)(uintptr_t)tls.current_frame; }
void zg_br_set_current_frame(uint64_t f) { tls.current_frame = (void *)(uintptr_t)f; }
uint64_t zg_br_base_frame(void) { return (uint64_t)(uintptr_t)tls.base_frame; }
void zg_br_set_base_frame(uint64_t f) { tls.base_frame = (void *)(uintptr_t)f; }
uint64_t zg_br_current_fiber(void) { return (uint64_t)(uintptr_t)tls.current_fiber; }
void zg_br_set_current_fiber(uint64_t f) { tls.current_fiber = (void *)(uintptr_t)f; }
uint64_t zg_br_swap_leaving_fiber(uint64_t f) {
    void *prev = tls.leaving_fiber;
    tls.leaving_fiber = (void *)(uintptr_t)f;
    return (uint64_t)(uintptr_t)prev;
}
uint64_t zg_br_base_sp_addr(void) { return (uint64_t)(uintptr_t)&tls.base_sp; }
uint64_t zg_br_base_sp(void) { return (uint64_t)(uintptr_t)tls.base_sp; }
uint64_t zg_br_code_cache_addr(void) { return (uint64_t)(uintptr_t)&tls.code_cache; }

// ---- MXCSR ----

uint32_t zg_br_stmxcsr(void) {
    uint32_t v;
    __asm__ volatile("stmxcsr %0" : "=m"(v));
    return v;
}

void zg_br_ldmxcsr(uint32_t v) {
    __asm__ volatile("ldmxcsr %0" : : "m"(v));
}

// ---- Clock & OS ----

int32_t zg_br_monotonic_ns(uint64_t *out_ns) {
    struct timespec now;
    if (clock_gettime(CLOCK_MONOTONIC, &now) != 0) {
        return 0;
    }
    *out_ns = (uint64_t)now.tv_sec * 1000000000ULL + (uint64_t)now.tv_nsec;
    return 1;
}

uint64_t zg_br_fiber_alloc(uint64_t fiber_bytes, uint64_t stack_bytes,
                           uint64_t *out_mapping, uint64_t *out_mapping_size,
                           int32_t *out_err) {
    void *fiber = calloc(1, (size_t)fiber_bytes);
    long page = sysconf(_SC_PAGESIZE);
    if (!fiber || page <= 0) {
        free(fiber);
        *out_err = 1; // cannot allocate native fiber state
        return 0;
    }
    size_t mapping_size = (size_t)stack_bytes + (size_t)page;
    void *mapping = mmap(NULL, mapping_size, PROT_READ | PROT_WRITE,
                         MAP_PRIVATE | MAP_ANONYMOUS | MAP_NORESERVE | MAP_STACK, -1, 0);
    if (mapping == MAP_FAILED || mprotect(mapping, (size_t)page, PROT_NONE) != 0) {
        if (mapping != MAP_FAILED) {
            munmap(mapping, mapping_size);
        }
        free(fiber);
        *out_err = 2; // cannot reserve guarded native fiber stack
        return 0;
    }
    *out_mapping = (uint64_t)(uintptr_t)mapping;
    *out_mapping_size = (uint64_t)mapping_size;
    *out_err = 0;
    return (uint64_t)(uintptr_t)fiber;
}

void zg_br_fiber_free(uint64_t fiber, uint64_t mapping, uint64_t mapping_size) {
    munmap((void *)(uintptr_t)mapping, (size_t)mapping_size);
    free((void *)(uintptr_t)fiber);
}

static const uint8_t BRIDGE_OWNER = 0;
uint64_t zg_br_owner_token(void) { return (uint64_t)(uintptr_t)&BRIDGE_OWNER; }
uint64_t zg_br_stack_entry_addr(void) { return (uint64_t)(uintptr_t)&bridge_stack_entry; }

// ---- Atomics ----

uint32_t zg_br_atomic_load_u32_relaxed(uint64_t addr) {
    return __atomic_load_n((const uint32_t *)(uintptr_t)addr, __ATOMIC_RELAXED);
}

uint32_t zg_br_atomic_load_u32_acquire(uint64_t addr) {
    return __atomic_load_n((const uint32_t *)(uintptr_t)addr, __ATOMIC_ACQUIRE);
}

void zg_br_atomic_store_u32_release(uint64_t addr, uint32_t val) {
    __atomic_store_n((uint32_t *)(uintptr_t)addr, val, __ATOMIC_RELEASE);
}

uint32_t zg_br_atomic_fetch_add_u32_relaxed(uint64_t addr, uint32_t val) {
    return __atomic_fetch_add((uint32_t *)(uintptr_t)addr, val, __ATOMIC_RELAXED);
}

uint32_t zg_br_atomic_fetch_sub_u32_acq_rel(uint64_t addr, uint32_t val) {
    return __atomic_fetch_sub((uint32_t *)(uintptr_t)addr, val, __ATOMIC_ACQ_REL);
}

uint32_t zg_br_atomic_cas_u32_acq_rel(uint64_t addr, uint32_t expected, uint32_t desired) {
    uint32_t exp = expected;
    return __atomic_compare_exchange_n((uint32_t *)(uintptr_t)addr, &exp, desired, 0,
                                       __ATOMIC_ACQ_REL, __ATOMIC_ACQUIRE) ? 1u : 0u;
}

static _Atomic uint32_t scene_seq = 0;
uint32_t zg_br_scene_seq_next(void) {
    return atomic_fetch_add_explicit(&scene_seq, 1u, memory_order_relaxed);
}

// ---- Image metadata & raw memory helpers ----

uint64_t zg_br_image_descriptor(void) { return (uint64_t)(uintptr_t)&cg_image_descriptor; }
uint64_t zg_br_image_patch_table(void) { return (uint64_t)(uintptr_t)&cg_image_patch_table; }
uint64_t zg_br_image_entries(void) { return (uint64_t)(uintptr_t)&cg_image_entries; }
uint64_t zg_br_patch_on_addr(void) { return (uint64_t)(uintptr_t)&rt_patch_on; }

uint8_t zg_br_read_u8(uint64_t addr) {
    return *(const uint8_t *)(uintptr_t)addr;
}

void zg_br_write_u8(uint64_t addr, uint8_t v) {
    *(uint8_t *)(uintptr_t)addr = v;
}

uint16_t zg_br_read_u16(uint64_t addr) {
    uint16_t v;
    memcpy(&v, (const void *)(uintptr_t)addr, 2);
    return v;
}

uint32_t zg_br_read_u32(uint64_t addr) {
    uint32_t v;
    memcpy(&v, (const void *)(uintptr_t)addr, 4);
    return v;
}

void zg_br_write_u32(uint64_t addr, uint32_t v) {
    memcpy((void *)(uintptr_t)addr, &v, 4);
}

uint64_t zg_br_read_u64(uint64_t addr) {
    uint64_t v;
    memcpy(&v, (const void *)(uintptr_t)addr, 8);
    return v;
}

void zg_br_write_u64(uint64_t addr, uint64_t v) {
    memcpy((void *)(uintptr_t)addr, &v, 8);
}

uint64_t zg_br_read_u64_vol(uint64_t addr) {
    return *(const volatile uint64_t *)(uintptr_t)addr;
}

void zg_br_write_u64_vol(uint64_t addr, uint64_t v) {
    *(volatile uint64_t *)(uintptr_t)addr = v;
}

int32_t zg_br_memcmp(uint64_t a, uint64_t b, uint64_t n) {
    return (int32_t)memcmp((const void *)(uintptr_t)a, (const void *)(uintptr_t)b, (size_t)n);
}

void zg_br_memcpy(uint64_t dst, uint64_t src, uint64_t n) {
    memcpy((void *)(uintptr_t)dst, (const void *)(uintptr_t)src, (size_t)n);
}

void zg_br_memset(uint64_t dst, uint8_t val, uint64_t n) {
    memset((void *)(uintptr_t)dst, val, (size_t)n);
}

uint64_t zg_br_alloc_zero(uint64_t n) {
    return (uint64_t)(uintptr_t)calloc(1, (size_t)n);
}

void zg_br_free(uint64_t ptr) {
    free((void *)(uintptr_t)ptr);
}

uint64_t zg_br_muldiv_u64(uint64_t a, uint64_t b, uint64_t d) {
    return (uint64_t)((unsigned __int128)a * (unsigned __int128)b / (unsigned __int128)d);
}

void zg_br_abort(void) {
    __builtin_trap();
}

// ---- Indirect C function-pointer dispatchers ----

void zg_br_call_callback(uint64_t fn_addr, uint64_t ctx, uint64_t cpu,
                         uint32_t tag, uint64_t a, uint64_t b, uint64_t reply) {
    typedef void (*Cb)(void *, void *, uint32_t, uint64_t, uint64_t, void *);
    ((Cb)(uintptr_t)fn_addr)((void *)(uintptr_t)ctx, (void *)(uintptr_t)cpu,
                             tag, a, b, (void *)(uintptr_t)reply);
}

void zg_br_call_callback_counters(uint64_t fn_addr, uint64_t ctx, uint64_t cpu,
                                  const void *snapshot, uint64_t reply) {
    typedef void (*Cb)(void *, void *, uint32_t, uint64_t, uint64_t, void *);
    ((Cb)(uintptr_t)fn_addr)((void *)(uintptr_t)ctx, (void *)(uintptr_t)cpu,
                             7u, (uint64_t)(uintptr_t)snapshot, 80u, (void *)(uintptr_t)reply);
}

void zg_br_call_callback_dispatch(uint64_t fn_addr, uint64_t ctx, uint64_t cpu,
                                  void *dispatch, uint64_t reply) {
    typedef void (*Cb)(void *, void *, uint32_t, uint64_t, uint64_t, void *);
    ((Cb)(uintptr_t)fn_addr)((void *)(uintptr_t)ctx, (void *)(uintptr_t)cpu,
                             9u, (uint64_t)(uintptr_t)dispatch, 120u, (void *)(uintptr_t)reply);
}

BridgeServiceLease zg_br_call_lease(uint64_t fn_addr, uint64_t ctx,
                                    uint32_t imm, uint64_t x0, uint64_t pc) {
    typedef BridgeServiceLease (*LeaseFn)(void *, uint32_t, uint64_t, uint64_t);
    return ((LeaseFn)(uintptr_t)fn_addr)((void *)(uintptr_t)ctx, imm, x0, pc);
}

BridgeRecorderReceipt zg_br_call_recorder(uint64_t fn_addr, uint64_t ctx, uint64_t cpu,
                                          uint64_t ordinary, uint64_t recorder) {
    typedef BridgeRecorderReceipt (*RecFn)(void *, void *, BridgeHostCallSlot);
    BridgeHostCallSlot slot = { ordinary, recorder };
    return ((RecFn)(uintptr_t)fn_addr)((void *)(uintptr_t)ctx, (void *)(uintptr_t)cpu, slot);
}

uint64_t zg_br_call_ticks(uint64_t fn_addr) {
    typedef uint64_t (*Fn)(void);
    return ((Fn)(uintptr_t)fn_addr)();
}

uint32_t zg_br_call_tick_hz(uint64_t fn_addr) {
    typedef uint32_t (*Fn)(void);
    return ((Fn)(uintptr_t)fn_addr)();
}

uint64_t zg_br_call_pacga(uint64_t fn_addr, uint64_t data, uint64_t modifier) {
    typedef uint64_t (*Fn)(uint64_t, uint64_t);
    return ((Fn)(uintptr_t)fn_addr)(data, modifier);
}

// ---- Forward declarations of Blood @c_fn(..., signal_safe: true) entries ----

extern BridgeAction bridge_dispatch_fast(void *cpu, void *frame, BridgeCodeCache *cache,
                                         uint32_t stop_val, uint32_t has_bound,
                                         uint64_t bound_pc, uint64_t bound_entry);
extern BridgeAction bridge_dispatch_slow(uint64_t cpu_addr, uint32_t has_bound,
                                         uint64_t bound_pc, uint64_t bound_entry);
extern BridgeAction bridge_gate_returned(uint64_t cpu_addr);
extern BridgeAction bridge_gate_callback(uint64_t cpu_addr, uint32_t tag, uint64_t a, uint64_t b);
extern BridgeAction bridge_gate_stop(void);
extern BridgeAction bridge_gate_poll(uint64_t cpu_addr);
extern BridgeAction bridge_gate_checkpoint_host(uint64_t cpu_addr, uint64_t address);
extern BridgeAction bridge_gate_try_service(uint64_t cpu_addr, uint32_t imm);
extern BridgeAction bridge_gate_svc(uint64_t cpu_addr, uint32_t imm, uint64_t pc);
extern BridgeAction bridge_gate_spin(uint64_t cpu_addr, uint64_t address);
extern BridgeAction bridge_gate_zero_pair(uint64_t cpu_addr, uint64_t address);
extern BridgeAction bridge_gate_ticks(void);
extern BridgeAction bridge_gate_tick_hz(void);
extern BridgeAction bridge_gate_pacga(uint64_t data, uint64_t modifier);
extern BridgeAction bridge_gate_ticks_to_ns(uint64_t ticks);
extern BridgeAction bridge_gate_ns_to_ticks(uint64_t ns);
extern BridgeAction bridge_gate_brk(uint64_t cpu_addr, uint32_t imm, uint64_t pc);
extern BridgeAction bridge_gate_udf(uint64_t cpu_addr, uint64_t pc);
extern BridgeAction bridge_gate_longjmp(uint64_t cpu_addr);
extern BridgeAction bridge_gate_cont_fault(void);
extern BridgeAction bridge_gate_fnprof(void);

extern uint64_t bridge_enter_begin(void *frame, uint64_t call_addr, uint32_t fused,
                                   uint64_t lease, uint64_t recorder);
extern void bridge_enter_end(void *frame);
extern BridgeAction bridge_resumed(uint64_t cpu_addr);
extern void bridge_fiber_start(uint64_t fiber_addr, uint64_t start_addr);
extern BridgeAction bridge_fiber_finish(uint64_t fiber_addr);
extern uint64_t bridge_cont_slot(uint64_t cpu_addr, uint64_t slots_addr,
                                 uint64_t count, uint64_t resume);
extern uint64_t bridge_lookup_in(uint64_t pc, const uint64_t *pcs, size_t pcs_len,
                                 const uint64_t *fns, size_t fns_len);
extern int32_t bridge_leaf_admit_in(void *frame, uint64_t pc, uint32_t stop_val);
extern void bridge_guest_cpu_op(void *cpu, uint32_t operation, uint32_t word);
extern void bridge_guest_fp_value_v2(uint64_t fpcr, uint32_t recipe, void *slot);
extern uint64_t bridge_scene_projection_phase(uint64_t manager, uint64_t view,
                                              uint64_t kind, uint64_t layout);
extern void bridge_guest_jump_link(uint64_t cpu_addr, uint64_t jump_addr,
                                   uint64_t host_addr, uint64_t pc);
extern uint32_t bridge_prepare_host_call(uint64_t dispatch_addr);
extern int32_t bridge_search_overrides(const uint64_t *overrides, size_t count, uint64_t pc);

// ---- Thin TLS-binding shims (1 TLS load -> direct Blood struct pointers) ----

static inline uint32_t frame_stop_word_load(const void *frame) {
    // Frame.stop_word is at byte offset 208 (verified in bridge_tests.blood).
    const uint32_t *stop_word = *(const uint32_t *const *)((const uint8_t *)frame + 208);
    return __atomic_load_n(stop_word, __ATOMIC_RELAXED);
}

static BridgeAction zg_shim_dispatch(void *cpu) {
    void *frame = tls.current_frame;
    uint32_t stop_val = frame_stop_word_load(frame);
    BridgeAction a = bridge_dispatch_fast(cpu, frame, &tls.code_cache, stop_val, 0, 0, 0);
    if (__builtin_expect(a.op == 3, 0)) {
        return bridge_dispatch_slow((uint64_t)(uintptr_t)cpu, 0, 0, 0);
    }
    return a;
}

static BridgeAction zg_shim_dispatch_bound(void *cpu, uint64_t pc, uint64_t entry) {
    void *frame = tls.current_frame;
    uint32_t stop_val = frame_stop_word_load(frame);
    BridgeAction a = bridge_dispatch_fast(cpu, frame, &tls.code_cache, stop_val, 1, pc, entry);
    if (__builtin_expect(a.op == 3, 0)) {
        return bridge_dispatch_slow((uint64_t)(uintptr_t)cpu, 1, pc, entry);
    }
    return a;
}

uint64_t zg_br_lookup_pc(uint64_t pc) {
    if (!&cg_image_entries) return 0;
    size_t n = (size_t)cg_image_entries.count;
    return bridge_lookup_in(pc, cg_image_entries.pcs, n, cg_image_entries.functions, n);
}

static int32_t zg_shim_leaf_admit(uint64_t pc) {
    void *frame = tls.current_frame;
    uint32_t stop_val = frame_stop_word_load(frame);
    return bridge_leaf_admit_in(frame, pc, stop_val);
}

int32_t zg_br_search_overrides(uint64_t overrides_addr, uint64_t count, uint64_t pc) {
    if (count == 0 || overrides_addr == 0) return 0;
    return bridge_search_overrides((const uint64_t *)(uintptr_t)overrides_addr, (size_t)count, pc);
}

uint64_t zg_br_prepare_host_call_addr(void) {
    return (uint64_t)(uintptr_t)&bridge_prepare_host_call;
}

// ---- Hot function-pointer table (33 slots = 264 bytes, matches gateway.s) ----

static void *const BRIDGE_HOT_TABLE[33] = {
    (void *)zg_shim_dispatch,              //  0 (  0)
    (void *)zg_shim_dispatch_bound,        //  1 (  8)
    (void *)bridge_gate_returned,          //  2 ( 16)
    (void *)bridge_gate_callback,          //  3 ( 24)
    (void *)bridge_gate_stop,              //  4 ( 32)
    (void *)bridge_gate_poll,              //  5 ( 40)
    (void *)bridge_gate_checkpoint_host,   //  6 ( 48)
    (void *)bridge_gate_try_service,       //  7 ( 56)
    (void *)bridge_gate_svc,               //  8 ( 64)
    (void *)bridge_gate_spin,              //  9 ( 72)
    (void *)bridge_gate_zero_pair,         // 10 ( 80)
    (void *)bridge_gate_ticks,             // 11 ( 88)
    (void *)bridge_gate_tick_hz,           // 12 ( 96)
    (void *)bridge_gate_pacga,             // 13 (104)
    (void *)bridge_gate_ticks_to_ns,       // 14 (112)
    (void *)bridge_gate_ns_to_ticks,       // 15 (120)
    (void *)bridge_gate_brk,               // 16 (128)
    (void *)bridge_gate_udf,               // 17 (136)
    (void *)bridge_gate_longjmp,           // 18 (144)
    (void *)bridge_gate_cont_fault,        // 19 (152)
    (void *)bridge_gate_fnprof,            // 20 (160)
    (void *)bridge_enter_begin,            // 21 (168)
    (void *)bridge_enter_end,              // 22 (176)
    (void *)bridge_resumed,                // 23 (184)
    (void *)bridge_fiber_start,            // 24 (192)
    (void *)bridge_fiber_finish,           // 25 (200)
    (void *)bridge_cont_slot,              // 26 (208)
    (void *)zg_br_lookup_pc,               // 27 (216)
    (void *)zg_shim_leaf_admit,            // 28 (224)
    (void *)bridge_guest_cpu_op,           // 29 (232)
    (void *)bridge_guest_fp_value_v2,      // 30 (240)
    (void *)bridge_scene_projection_phase, // 31 (248)
    (void *)bridge_guest_jump_link,        // 32 (256)
};

uint64_t zg_br_hot_table(void) {
    return (uint64_t)(uintptr_t)&BRIDGE_HOT_TABLE[0];
}
