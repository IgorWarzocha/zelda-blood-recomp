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

// Frame, Call, Cpu, and Recorder layouts (must match abi.blood and frame.blood).
#define BR_HOST_BASE              0x7020000000ULL
#define BR_HOST_SIZE              0x100000ULL
#define BR_RET_HOST               0x70200ff000ULL
#define BR_MAX_GRANT              250000ULL
#define BR_HOST_CLOCK_STRIDE      64u
#define BR_CLOCK_SAFETY_MARGIN_NS 24000ULL

#define BR_MXCSR_DEFAULT          0x1f80u
#define BR_MXCSR_FLUSH_BITS       0x8040u
#define BR_MXCSR_CLEAR_MASK       0xffff1fbfu
#define BR_FPCR_FZ_BIT            0x01000000ULL

#define BR_FRAME_STOP             0
#define BR_FRAME_CALL             64
#define BR_FRAME_CALLER_FP        80
#define BR_FRAME_CLOCK_STRIDE     84
#define BR_FRAME_CHECKPOINT_NS    88
#define BR_FRAME_LAST_CLOCK_NS    96
#define BR_FRAME_CNT_REQUESTED    104
#define BR_FRAME_CNT_LOOKUP_HITS  120
#define BR_FRAME_CNT_LOOKUP_MISS  128
#define BR_FRAME_CNT_HOST_CALLS   160
#define BR_FRAME_CNT_SVC          168
#define BR_FRAME_CNT_SPIN         176
#define BR_FRAME_FIRST_OVERRIDE   184
#define BR_FRAME_LEASE            192
#define BR_FRAME_RECORDER         200
#define BR_FRAME_STOP_WORD        208
#define BR_FRAME_FUSED            248
#define BR_FRAME_LEAF_CLK_FAILED  249

#define BR_CALL_OVERRIDES         16
#define BR_CALL_OVERRIDE_COUNT    24
#define BR_CALL_CONTEXT           40
#define BR_CALL_CALLBACK          48
#define BR_CALL_REPLY             56
#define BR_CALL_REPLY_VALUE       56
#define BR_CALL_REPLY_KIND        64
#define BR_CALL_REPLY_CODE        68

#define BR_CPU_X0                 0
#define BR_CPU_PC                 264
#define BR_CPU_FPCR               320

#define BR_REC_SLOTS              0
#define BR_REC_SLOT_COUNT         8

#if defined(__clang__) || defined(__GNUC__)
#define BR_NO_STACK_PROT __attribute__((no_stack_protector))
#else
#define BR_NO_STACK_PROT
#endif

BR_NO_STACK_PROT
static inline uint32_t br_stmxcsr(void) {
    uint32_t v;
    __asm__ volatile("stmxcsr %0" : "=m"(v));
    return v;
}

BR_NO_STACK_PROT
static inline void br_ldmxcsr(uint32_t v) {
    __asm__ volatile("ldmxcsr %0" : : "m"(v));
}

BR_NO_STACK_PROT
static inline void br_fp_restore_from(uint32_t saved, uint32_t cur) {
    if (__builtin_expect(cur != saved, 0)) {
        br_ldmxcsr(saved);
    }
}

BR_NO_STACK_PROT
static inline void br_fp_restore_and_sync(uint32_t saved, const uint8_t *cpu) {
    uint64_t fpcr = *(const uint64_t *)(cpu + BR_CPU_FPCR);
    uint32_t flush = (fpcr & BR_FPCR_FZ_BIT) ? BR_MXCSR_FLUSH_BITS : 0u;
    uint32_t wanted = (saved & BR_MXCSR_CLEAR_MASK) | flush;
    uint32_t cur = br_stmxcsr();
    if (__builtin_expect(cur != wanted, 0)) {
        br_ldmxcsr(wanted);
    }
}

BR_NO_STACK_PROT
uint32_t zg_br_stmxcsr(void) {
    return br_stmxcsr();
}

BR_NO_STACK_PROT
void zg_br_ldmxcsr(uint32_t v) {
    br_ldmxcsr(v);
}

BR_NO_STACK_PROT
void zg_br_fp_restore(uint32_t saved) {
    uint32_t cur = br_stmxcsr();
    if (__builtin_expect(cur != saved, 0)) {
        br_ldmxcsr(saved);
    }
}

BR_NO_STACK_PROT
void zg_br_fp_reset(uint64_t cpu_addr) {
    uint64_t fpcr = *(const uint64_t *)((const uint8_t *)(uintptr_t)cpu_addr + BR_CPU_FPCR);
    uint32_t flush = (fpcr & BR_FPCR_FZ_BIT) ? BR_MXCSR_FLUSH_BITS : 0u;
    uint32_t wanted = BR_MXCSR_DEFAULT | flush;
    uint32_t cur = br_stmxcsr();
    if (__builtin_expect(cur != wanted, 0)) {
        br_ldmxcsr(wanted);
    }
}

BR_NO_STACK_PROT
void zg_br_fp_sync(uint64_t cpu_addr) {
    uint32_t cur = br_stmxcsr();
    uint64_t fpcr = *(const uint64_t *)((const uint8_t *)(uintptr_t)cpu_addr + BR_CPU_FPCR);
    uint32_t flush = (fpcr & BR_FPCR_FZ_BIT) ? BR_MXCSR_FLUSH_BITS : 0u;
    uint32_t wanted = (cur & BR_MXCSR_CLEAR_MASK) | flush;
    if (__builtin_expect(cur != wanted, 0)) {
        br_ldmxcsr(wanted);
    }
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

BR_NO_STACK_PROT
static inline void br_call_cb_with_fp(uint64_t frame_addr, uint64_t invoke, uint64_t ctx,
                                      uint64_t cpu_addr, uint32_t tag, uint64_t a, uint64_t b,
                                      uint64_t reply_addr) {
    const uint8_t *frame = (const uint8_t *)(uintptr_t)frame_addr;
    uint32_t guest_fp = br_stmxcsr();
    uint32_t caller_fp = *(const uint32_t *)(frame + BR_FRAME_CALLER_FP);
    br_fp_restore_from(caller_fp, guest_fp);
    typedef void (*Cb)(void *, void *, uint32_t, uint64_t, uint64_t, void *);
    ((Cb)(uintptr_t)invoke)((void *)(uintptr_t)ctx, (void *)(uintptr_t)cpu_addr,
                            tag, a, b, (void *)(uintptr_t)reply_addr);
    br_fp_restore_and_sync(guest_fp, (const uint8_t *)(uintptr_t)cpu_addr);
}

BR_NO_STACK_PROT
int32_t zg_br_callback_step(uint64_t frame_addr, uint64_t cpu_addr,
                            uint32_t tag, uint64_t a, uint64_t b, uint64_t *out_val) {
    uint8_t *frame = (uint8_t *)(uintptr_t)frame_addr;
    const uint32_t *stop_word = *(const uint32_t *const *)(frame + BR_FRAME_STOP_WORD);
    uint32_t stop_code = __atomic_load_n(stop_word, __ATOMIC_RELAXED);
    uint8_t *call = *(uint8_t **)(frame + BR_FRAME_CALL);
    uint8_t *reply = call + BR_CALL_REPLY;
    if (__builtin_expect(stop_code != 0, 0)) {
        *(uint32_t *)(reply + 8) = 1u;
        *(uint32_t *)(reply + 12) = stop_code;
        return 1;
    }
    if (tag == 1u) {
        *(uint64_t *)(frame + BR_FRAME_CNT_HOST_CALLS) += 1;
    } else if (tag == 2u) {
        *(uint64_t *)(frame + BR_FRAME_CNT_SVC) += 1;
    } else if (tag == 3u) {
        *(uint64_t *)(frame + BR_FRAME_CNT_SPIN) += 1;
    }
    uint64_t invoke = *(const uint64_t *)(call + BR_CALL_CALLBACK);
    if (__builtin_expect(invoke == 0, 0)) {
        return 2;
    }
    uint64_t ctx = *(const uint64_t *)(call + BR_CALL_CONTEXT);
    br_call_cb_with_fp(frame_addr, invoke, ctx, cpu_addr, tag, a, b, (uint64_t)(uintptr_t)reply);
    uint32_t kind = *(const uint32_t *)(reply + 8);
    if (__builtin_expect(kind == 0u, 1)) {
        *out_val = *(const uint64_t *)reply;
        return 0;
    }
    if (kind == 3u) {
        *out_val = *(const uint64_t *)reply;
        *(uint32_t *)(reply + 8) = 0u;
        return 3;
    }
    return 1;
}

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

BR_NO_STACK_PROT
void zg_br_call_callback_counters_fp(uint64_t frame_addr, uint64_t fn_addr, uint64_t ctx,
                                     uint64_t cpu, const void *snapshot, uint64_t reply) {
    br_call_cb_with_fp(frame_addr, fn_addr, ctx, cpu, 7u, (uint64_t)(uintptr_t)snapshot, 80u, reply);
}

void zg_br_call_callback_dispatch(uint64_t fn_addr, uint64_t ctx, uint64_t cpu,
                                  void *dispatch, uint64_t reply) {
    typedef void (*Cb)(void *, void *, uint32_t, uint64_t, uint64_t, void *);
    ((Cb)(uintptr_t)fn_addr)((void *)(uintptr_t)ctx, (void *)(uintptr_t)cpu,
                             9u, (uint64_t)(uintptr_t)dispatch, 120u, (void *)(uintptr_t)reply);
}

BR_NO_STACK_PROT
void zg_br_call_callback_dispatch_fp(uint64_t frame_addr, uint64_t fn_addr, uint64_t ctx,
                                     uint64_t cpu, void *dispatch, uint64_t reply) {
    br_call_cb_with_fp(frame_addr, fn_addr, ctx, cpu, 9u, (uint64_t)(uintptr_t)dispatch, 120u, reply);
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
extern BridgeAction bridge_finish_switch(uint64_t cpu_addr, uint32_t tag, uint64_t target);
extern BridgeAction bridge_fault_no_callback(uint64_t cpu_addr);
extern BridgeAction bridge_fault_bad_service_grant(uint64_t cpu_addr);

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

// ---- Fast TLS-bound dispatch, leaf-admit, and callback paths ----
// Slow paths, faults, fiber switches, and checkpoints stay in Blood.

static inline uint32_t frame_stop_word_load(const uint8_t *frame) {
    const uint32_t *stop_word = *(const uint32_t *const *)(frame + BR_FRAME_STOP_WORD);
    return __atomic_load_n(stop_word, __ATOMIC_RELAXED);
}

static inline uint64_t br_sat_add_u64(uint64_t a, uint64_t b) {
    return (a > UINT64_MAX - b) ? UINT64_MAX : (a + b);
}

static inline int br_is_host_slot(uint64_t pc) {
    uint64_t offset = pc - BR_HOST_BASE;
    return offset < BR_HOST_SIZE && (offset & 15u) == 0;
}

static inline uint64_t br_lookup_sorted(uint64_t pc, const uint64_t *pcs,
                                        const uint64_t *fns, size_t n) {
    size_t first = 0;
    size_t rest = n;
    while (rest != 0) {
        size_t half = rest >> 1;
        size_t idx = first + half;
        uint64_t cur = pcs[idx];
        if (cur == pc) {
            return fns[idx];
        } else if (cur < pc) {
            first = idx + 1;
            rest = rest - half - 1;
        } else {
            rest = half;
        }
    }
    return 0;
}

static inline int br_contains_sorted(const uint64_t *xs, size_t n, uint64_t target) {
    size_t first = 0;
    size_t rest = n;
    while (rest != 0) {
        size_t half = rest >> 1;
        size_t idx = first + half;
        uint64_t cur = xs[idx];
        if (cur == target) {
            return 1;
        } else if (cur < target) {
            first = idx + 1;
            rest = rest - half - 1;
        } else {
            rest = half;
        }
    }
    return 0;
}

__attribute__((noinline))
static int br_search_overrides_cold(const uint8_t *frame, uint64_t pc) {
    const uint8_t *call = *(const uint8_t *const *)(frame + BR_FRAME_CALL);
    uint64_t count = *(const uint64_t *)(call + BR_CALL_OVERRIDE_COUNT);
    if (count == 0) {
        return 0;
    }
    const uint64_t *overrides = *(const uint64_t *const *)(call + BR_CALL_OVERRIDES);
    return br_contains_sorted(overrides, (size_t)count, pc);
}

static inline int br_overridden_in(const uint8_t *frame, uint64_t pc) {
    uint64_t first = *(const uint64_t *)(frame + BR_FRAME_FIRST_OVERRIDE);
    if (__builtin_expect(pc < first, 1)) {
        return 0;
    }
    if (__builtin_expect(pc == first, 0)) {
        return 1;
    }
    const uint8_t *call = *(const uint8_t *const *)(frame + BR_FRAME_CALL);
    uint64_t count = *(const uint64_t *)(call + BR_CALL_OVERRIDE_COUNT);
    if (__builtin_expect(count <= 1, 0)) {
        return 0;
    }
    const uint64_t *overrides = *(const uint64_t *const *)(call + BR_CALL_OVERRIDES);
    if (__builtin_expect(pc < overrides[1], 1)) {
        return 0;
    }
    if (__builtin_expect(pc == overrides[1], 0)) {
        return 1;
    }
    if (__builtin_expect(count <= 2 || pc < overrides[2], 1)) {
        return 0;
    }
    return br_search_overrides_cold(frame, pc);
}

__attribute__((noinline))
static uint64_t br_lookup_pc_cold(uint64_t pc) {
    if (!&cg_image_entries) return 0;
    return br_lookup_sorted(pc, cg_image_entries.pcs, cg_image_entries.functions,
                            (size_t)cg_image_entries.count);
}

uint64_t zg_br_lookup_pc(uint64_t pc) {
    return br_lookup_pc_cold(pc);
}

__attribute__((noinline))
static int32_t br_leaf_admit_clock(uint8_t *frame, uint64_t deadline) {
    uint64_t now = 0;
    if (__builtin_expect(!zg_br_monotonic_ns(&now), 0)) {
        frame[BR_FRAME_LEAF_CLK_FAILED] = 1u;
        return 0;
    }
    *(uint64_t *)(frame + BR_FRAME_LAST_CLOCK_NS) = now;
    return now < deadline ? 1 : 0;
}

__attribute__((always_inline))
static inline BridgeAction br_dispatch_fast_impl(void *cpu, int has_bound,
                                                 uint64_t bound_pc, uint64_t bound_entry) {
    BridgeTls *t = &tls;
    uint8_t *frame = (uint8_t *)t->current_frame;
    if (__builtin_expect(!frame, 0)) {
        return bridge_dispatch_slow((uint64_t)(uintptr_t)cpu, (uint32_t)has_bound, bound_pc, bound_entry);
    }
    if (__builtin_expect(frame[BR_FRAME_FUSED] == 0, 0)) {
        return bridge_dispatch_slow((uint64_t)(uintptr_t)cpu, (uint32_t)has_bound, bound_pc, bound_entry);
    }
    if (__builtin_expect(frame_stop_word_load(frame) != 0, 0)) {
        return bridge_dispatch_slow((uint64_t)(uintptr_t)cpu, (uint32_t)has_bound, bound_pc, bound_entry);
    }
    uint64_t initial = *(const uint64_t *)((const uint8_t *)cpu + BR_CPU_PC);
    // br_is_host_slot also rejects RET_HOST (0x70200ff000).
    if (__builtin_expect(br_is_host_slot(initial), 0)) {
        return bridge_dispatch_slow((uint64_t)(uintptr_t)cpu, (uint32_t)has_bound, bound_pc, bound_entry);
    }
    if (__builtin_expect(br_overridden_in(frame, initial), 0)) {
        return bridge_dispatch_slow((uint64_t)(uintptr_t)cpu, (uint32_t)has_bound, bound_pc, bound_entry);
    }
    if (__builtin_expect(frame[BR_FRAME_LEAF_CLK_FAILED] != 0, 0)) {
        return bridge_dispatch_slow((uint64_t)(uintptr_t)cpu, (uint32_t)has_bound, bound_pc, bound_entry);
    }
    if (__builtin_expect(*(const uint64_t *)(frame + BR_FRAME_CHECKPOINT_NS) == 0, 0)) {
        return bridge_dispatch_slow((uint64_t)(uintptr_t)cpu, (uint32_t)has_bound, bound_pc, bound_entry);
    }
    uint64_t req = *(const uint64_t *)(frame + BR_FRAME_CNT_REQUESTED);
    if (__builtin_expect((req & 127u) == 0, 0)) {
        return bridge_dispatch_slow((uint64_t)(uintptr_t)cpu, (uint32_t)has_bound, bound_pc, bound_entry);
    }
    *(uint64_t *)(frame + BR_FRAME_CNT_REQUESTED) = req + 1;
    if (has_bound && __builtin_expect(initial == bound_pc, 1)) {
        return (BridgeAction){ bound_entry, 1 };
    }
    size_t idx = (size_t)(((initial >> 2) ^ (initial >> 14)) & 4095u);
    BridgeCodeEntry *slot = &t->code_cache.entries[idx];
    if (__builtin_expect(slot->pc == initial && slot->entry != 0, 1)) {
        *(uint64_t *)(frame + BR_FRAME_CNT_LOOKUP_HITS) += 1;
        return (BridgeAction){ slot->entry, 1 };
    }
    uint64_t entry = br_lookup_pc_cold(initial);
    if (__builtin_expect(entry != 0, 1)) {
        *(uint64_t *)(frame + BR_FRAME_CNT_LOOKUP_MISS) += 1;
        slot->pc = initial;
        slot->entry = entry;
        return (BridgeAction){ entry, 1 };
    }
    *(uint64_t *)(frame + BR_FRAME_CNT_REQUESTED) = req;
    return bridge_dispatch_slow((uint64_t)(uintptr_t)cpu, (uint32_t)has_bound, bound_pc, bound_entry);
}

__attribute__((visibility("hidden")))
BridgeAction zg_br_dispatch_fast(void *cpu) {
    return br_dispatch_fast_impl(cpu, 0, 0, 0);
}

__attribute__((visibility("hidden")))
BridgeAction zg_br_dispatch_bound_fast(void *cpu, uint64_t pc, uint64_t entry) {
    return br_dispatch_fast_impl(cpu, 1, pc, entry);
}

__attribute__((visibility("hidden")))
int32_t zg_br_leaf_admit_fast(uint64_t pc) {
    // HOST_BASE..HOST_BASE+HOST_SIZE includes RET_HOST (0x70200ff000).
    if (__builtin_expect((pc - BR_HOST_BASE) < BR_HOST_SIZE, 0)) {
        return 0;
    }
    uint8_t *frame = (uint8_t *)tls.current_frame;
    if (__builtin_expect(!frame, 0)) {
        return 0;
    }
    if (__builtin_expect(frame_stop_word_load(frame) != 0, 0)) {
        return 0;
    }
    uint64_t deadline = *(const uint64_t *)(frame + BR_FRAME_CHECKPOINT_NS);
    if (__builtin_expect(deadline == 0, 0)) {
        return 0;
    }
    if (__builtin_expect(frame[BR_FRAME_LEAF_CLK_FAILED] != 0, 0)) {
        return 0;
    }
    if (__builtin_expect(br_overridden_in(frame, pc), 0)) {
        return 0;
    }
    uint64_t req = *(const uint64_t *)(frame + BR_FRAME_CNT_REQUESTED);
    *(uint64_t *)(frame + BR_FRAME_CNT_REQUESTED) = req + 1;
    if (__builtin_expect((req & 255u) == 0, 0)) {
        return br_leaf_admit_clock(frame, deadline);
    }
    return 1;
}

BR_NO_STACK_PROT
static inline BridgeAction br_callback_action_in(uint8_t *frame, uint64_t cpu_addr,
                                                 uint32_t tag, uint64_t a, uint64_t b,
                                                 int stop_checked) {
    uint8_t *call = *(uint8_t **)(frame + BR_FRAME_CALL);
    uint8_t *reply = call + BR_CALL_REPLY;
    if (!stop_checked) {
        uint32_t stop_code = frame_stop_word_load(frame);
        if (__builtin_expect(stop_code != 0, 0)) {
            *(uint32_t *)(reply + 8) = 1u;
            *(uint32_t *)(reply + 12) = stop_code;
            return (BridgeAction){ (uint64_t)(uintptr_t)(frame + BR_FRAME_STOP), 2 };
        }
    }
    if (tag == 1u) {
        *(uint64_t *)(frame + BR_FRAME_CNT_HOST_CALLS) += 1;
    } else if (tag == 2u) {
        *(uint64_t *)(frame + BR_FRAME_CNT_SVC) += 1;
    } else if (tag == 3u) {
        *(uint64_t *)(frame + BR_FRAME_CNT_SPIN) += 1;
    }
    uint64_t invoke = *(const uint64_t *)(call + BR_CALL_CALLBACK);
    if (__builtin_expect(invoke == 0, 0)) {
        return bridge_fault_no_callback(cpu_addr);
    }
    uint64_t ctx = *(const uint64_t *)(call + BR_CALL_CONTEXT);
    br_call_cb_with_fp((uint64_t)(uintptr_t)frame, invoke, ctx, cpu_addr, tag, a, b,
                       (uint64_t)(uintptr_t)reply);
    uint32_t kind = *(const uint32_t *)(reply + 8);
    if (__builtin_expect(kind == 0u, 1)) {
        return (BridgeAction){ *(const uint64_t *)reply, 0 };
    }
    if (kind == 3u) {
        uint64_t target = *(const uint64_t *)reply;
        *(uint32_t *)(reply + 8) = 0u;
        return bridge_finish_switch(cpu_addr, tag, target);
    }
    return (BridgeAction){ (uint64_t)(uintptr_t)(frame + BR_FRAME_STOP), 2 };
}

__attribute__((visibility("hidden")))
BR_NO_STACK_PROT
BridgeAction zg_br_callback_fast(uint64_t cpu_addr, uint32_t tag, uint64_t a, uint64_t b) {
    uint8_t *frame = (uint8_t *)tls.current_frame;
    if (__builtin_expect(!frame, 0)) {
        return bridge_gate_callback(cpu_addr, tag, a, b);
    }
    return br_callback_action_in(frame, cpu_addr, tag, a, b, 0);
}

__attribute__((noinline))
static int br_try_service_fast(uint8_t *frame, uint64_t cpu_addr, uint32_t imm,
                               uint64_t lease, int *out_bad_grant) {
    *out_bad_grant = 0;
    if (__builtin_expect(
            frame_stop_word_load(frame) != 0 ||
            frame[BR_FRAME_LEAF_CLK_FAILED] != 0,
            0)) {
        return 0;
    }
    uint64_t deadline = *(const uint64_t *)(frame + BR_FRAME_CHECKPOINT_NS);
    uint64_t cached = *(const uint64_t *)(frame + BR_FRAME_LAST_CLOCK_NS);
    uint32_t stride = *(const uint32_t *)(frame + BR_FRAME_CLOCK_STRIDE);
    uint64_t start;
    if (__builtin_expect(
            deadline != 0 && cached != 0 && stride != 0 &&
            br_sat_add_u64(cached, BR_CLOCK_SAFETY_MARGIN_NS) < deadline,
            1)) {
        *(uint32_t *)(frame + BR_FRAME_CLOCK_STRIDE) = stride - 1;
        start = cached;
    } else {
        uint64_t now = 0;
        if (__builtin_expect(!zg_br_monotonic_ns(&now), 0)) {
            return 0;
        }
        *(uint64_t *)(frame + BR_FRAME_LAST_CLOCK_NS) = now;
        *(uint32_t *)(frame + BR_FRAME_CLOCK_STRIDE) = BR_HOST_CLOCK_STRIDE - 1;
        start = now;
    }
    const uint8_t *call = *(const uint8_t *const *)(frame + BR_FRAME_CALL);
    uint64_t ctx = *(const uint64_t *)(call + BR_CALL_CONTEXT);
    const uint8_t *cpu = (const uint8_t *)(uintptr_t)cpu_addr;
    uint64_t x0 = *(const uint64_t *)(cpu + BR_CPU_X0);
    uint64_t pc = *(const uint64_t *)(cpu + BR_CPU_PC);
    typedef BridgeServiceLease (*LeaseFn)(void *, uint32_t, uint64_t, uint64_t);
    BridgeServiceLease receipt = ((LeaseFn)(uintptr_t)lease)((void *)(uintptr_t)ctx, imm, x0, pc);
    if (__builtin_expect(receipt.remaining_ns == 0, 0)) {
        *(uint32_t *)(frame + BR_FRAME_CLOCK_STRIDE) = 0;
        return 0;
    }
    if (__builtin_expect(receipt.remaining_ns > BR_MAX_GRANT, 0)) {
        *out_bad_grant = 1;
        return 0;
    }
    *(uint64_t *)((uint8_t *)(uintptr_t)cpu_addr + BR_CPU_X0) = receipt.value;
    *(uint64_t *)(frame + BR_FRAME_CNT_SVC) += 1;
    *(uint64_t *)(frame + BR_FRAME_CHECKPOINT_NS) = start + receipt.remaining_ns;
    if (receipt.remaining_ns <= BR_CLOCK_SAFETY_MARGIN_NS) {
        *(uint32_t *)(frame + BR_FRAME_CLOCK_STRIDE) = 0;
    }
    return 1;
}

__attribute__((visibility("hidden")))
BR_NO_STACK_PROT
BridgeAction zg_br_svc_fast(uint64_t cpu_addr, uint32_t imm, uint64_t pc) {
    uint8_t *frame = (uint8_t *)tls.current_frame;
    if (__builtin_expect(!frame, 0)) {
        return bridge_gate_svc(cpu_addr, imm, pc);
    }
    uint64_t lease = *(const uint64_t *)(frame + BR_FRAME_LEASE);
    if (lease != 0 && (imm == 0x0bu || imm == 0x10u)) {
        int bad_grant = 0;
        if (br_try_service_fast(frame, cpu_addr, imm, lease, &bad_grant)) {
            return (BridgeAction){ 0, 0 };
        }
        if (__builtin_expect(bad_grant, 0)) {
            return bridge_fault_bad_service_grant(cpu_addr);
        }
    }
    return br_callback_action_in(frame, cpu_addr, 2u, (uint64_t)imm, pc, 0);
}

__attribute__((visibility("hidden")))
BR_NO_STACK_PROT
BridgeAction zg_br_checkpoint_host_fast(uint64_t cpu_addr, uint64_t address) {
    uint8_t *frame = (uint8_t *)tls.current_frame;
    if (__builtin_expect(!frame, 0)) {
        return bridge_gate_checkpoint_host(cpu_addr, address);
    }
    uint64_t deadline = *(const uint64_t *)(frame + BR_FRAME_CHECKPOINT_NS);
    uint64_t cached = *(const uint64_t *)(frame + BR_FRAME_LAST_CLOCK_NS);
    uint32_t stride = *(const uint32_t *)(frame + BR_FRAME_CLOCK_STRIDE);
    if (__builtin_expect(
            frame_stop_word_load(frame) != 0 ||
            frame[BR_FRAME_LEAF_CLK_FAILED] != 0 ||
            deadline == 0 ||
            cached == 0 ||
            stride == 0 ||
            br_sat_add_u64(cached, BR_CLOCK_SAFETY_MARGIN_NS) >= deadline,
            0)) {
        return bridge_gate_checkpoint_host(cpu_addr, address);
    }
    uint64_t ordinary = 0;
    uint64_t offset = address - BR_HOST_BASE;
    if (offset < BR_HOST_SIZE && (offset & 15u) == 0) {
        const uint8_t *rec = *(const uint8_t *const *)(frame + BR_FRAME_RECORDER);
        if (rec) {
            uint64_t index = offset >> 4;
            uint64_t slot_count = *(const uint64_t *)(rec + BR_REC_SLOT_COUNT);
            if (index < slot_count) {
                const uint8_t *slots_base = *(const uint8_t *const *)(rec + BR_REC_SLOTS);
                const BridgeHostCallSlot *slot = (const BridgeHostCallSlot *)(slots_base + index * 16u);
                ordinary = slot->ordinary;
                if (__builtin_expect(slot->recorder != 0, 0)) {
                    return bridge_gate_checkpoint_host(cpu_addr, address);
                }
            }
        }
    }
    *(uint64_t *)(frame + BR_FRAME_CNT_REQUESTED) += 1;
    *(uint32_t *)(frame + BR_FRAME_CLOCK_STRIDE) = stride - 1;
    BridgeAction a = br_callback_action_in(frame, cpu_addr, 1u, address, ordinary, 1);
    if (__builtin_expect(a.op == 0, 1)) {
        a.value = 1u;
    }
    return a;
}

static BR_NO_STACK_PROT BridgeAction zg_shim_spin(uint64_t cpu_addr, uint64_t address) {
    uint8_t *frame = (uint8_t *)tls.current_frame;
    if (__builtin_expect(!frame, 0)) {
        return bridge_gate_spin(cpu_addr, address);
    }
    return br_callback_action_in(frame, cpu_addr, 3u, address, 0, 0);
}

static BR_NO_STACK_PROT BridgeAction zg_shim_zero_pair(uint64_t cpu_addr, uint64_t address) {
    uint8_t *frame = (uint8_t *)tls.current_frame;
    if (__builtin_expect(!frame, 0)) {
        return bridge_gate_zero_pair(cpu_addr, address);
    }
    BridgeAction a = br_callback_action_in(frame, cpu_addr, 10u, address, 0, 0);
    if (__builtin_expect(a.op == 0, 1)) {
        a.value = a.value != 0 ? 1u : 0u;
    }
    return a;
}

int32_t zg_br_search_overrides(uint64_t overrides_addr, uint64_t count, uint64_t pc) {
    if (count == 0 || overrides_addr == 0) return 0;
    return br_contains_sorted((const uint64_t *)(uintptr_t)overrides_addr, (size_t)count, pc);
}

uint64_t zg_br_prepare_host_call_addr(void) {
    return (uint64_t)(uintptr_t)&bridge_prepare_host_call;
}

// ---- Hot function-pointer table (33 slots = 264 bytes, matches gateway.s) ----

static void *const BRIDGE_HOT_TABLE[33] = {
    (void *)zg_br_dispatch_fast,           //  0 (  0)
    (void *)zg_br_dispatch_bound_fast,     //  1 (  8)
    (void *)bridge_gate_returned,          //  2 ( 16)
    (void *)zg_br_callback_fast,           //  3 ( 24)
    (void *)bridge_gate_stop,              //  4 ( 32)
    (void *)bridge_gate_poll,              //  5 ( 40)
    (void *)zg_br_checkpoint_host_fast,    //  6 ( 48)
    (void *)bridge_gate_try_service,       //  7 ( 56)
    (void *)zg_br_svc_fast,                //  8 ( 64)
    (void *)zg_shim_spin,                  //  9 ( 72)
    (void *)zg_shim_zero_pair,             // 10 ( 80)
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
    (void *)zg_br_leaf_admit_fast,         // 28 (224)
    (void *)bridge_guest_cpu_op,           // 29 (232)
    (void *)bridge_guest_fp_value_v2,      // 30 (240)
    (void *)bridge_scene_projection_phase, // 31 (248)
    (void *)bridge_guest_jump_link,        // 32 (256)
};

uint64_t zg_br_hot_table(void) {
    return (uint64_t)(uintptr_t)&BRIDGE_HOT_TABLE[0];
}
