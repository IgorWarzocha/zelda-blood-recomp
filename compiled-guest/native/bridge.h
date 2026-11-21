#pragma once
#include "cpu.h"
#include <setjmp.h>
#include <stddef.h>
#include <stdint.h>
#include <stdatomic.h>
#include <fenv.h>

#define CG_EXPORT __attribute__((visibility("default")))
#define CG_RET_HOST UINT64_C(0x70200ff000)

typedef struct {
    uint64_t value;
    uint32_t kind, code;
    char message[256];
} CgReply;

typedef void (*CgCallback)(void *, Cpu *, uint32_t, uint64_t, uint64_t, CgReply *);
// Private opt-in entry capability; the established CgCall ABI stays unchanged.
typedef struct { uint64_t value, remaining_ns; } CgServiceLease;
typedef CgServiceLease (*CgLeaseService)(void *, uint32_t, uint64_t, uint64_t);
typedef struct {
    uint64_t remaining_ns;
    uint32_t result, reserved;
} CgRecorderReceipt;
typedef CgRecorderReceipt (*CgRecorderService)(void *, Cpu *, uint64_t);
typedef struct {
    Cpu *cpu;
    uint64_t entry;
    const uint64_t *overrides;
    size_t override_count;
    const _Atomic uint32_t *stop;
    void *context;
    CgCallback callback;
    CgReply reply;
    uint64_t (*ticks)(void);
    uint32_t (*tick_hz)(void);
    uint64_t (*pacga)(uint64_t, uint64_t);
} CgCall;

typedef struct {
    const char *name;
    uint64_t base, size, count;
} CgModule;
typedef struct { const char *name, *sha256; } CgHash;
typedef struct { uint64_t address; uint32_t original, replacement; } CgImagePatch;
typedef struct {
    uint32_t version, cpu_size, cpu_align, module_count;
    const CgModule *modules;
    size_t hash_count;
    const CgHash *hashes;
    size_t patch_count;
    const CgImagePatch *patches;
    uint64_t tick_hz;
} CgDescriptor;

typedef struct {
    uint64_t requested, actual, lookup_hits, lookup_misses;
    uint64_t ticks, tick_hz, pacga, host_calls, svc, spin;
} CgCounters;

// Private to the opt-in fused entry. The Rust callback retains this C stack
// record only until it returns. prepare must return normally, never longjmp.
typedef struct CgDispatch {
    CgCounters counters;
    uint64_t start_ns, remaining_ns, address;
    uint32_t (*prepare)(struct CgDispatch *);
    uint32_t dispatched;
} CgDispatch;

typedef struct {
    uint64_t pc;
    // Zero is empty, one is ordinary guest code, two is a host override.
    uint8_t kind;
} CgOverrideEntry;

typedef struct CgFrame {
    CgCall *call;
    jmp_buf stop;
    struct CgFrame *previous;
    fenv_t caller_fp;
    uint64_t checkpoint_after_ns;
    CgCounters counters;
    CgOverrideEntry override_cache[64];
    int fused_dispatch;
    CgLeaseService lease_service;
    CgRecorderService recorder_service;
    int native_leaf_clock_failed;
} CgFrame;

extern _Thread_local CgFrame *cg_frame;
uint64_t cg_callback(Cpu *, uint32_t, uint64_t, uint64_t);
_Noreturn void cg_fault(Cpu *, const char *, ...);
GuestFn cg_lookup(uint64_t);
GuestFn cg_cached_lookup(uint64_t);
int cg_overridden(uint64_t);
int cg_native_leaf_admit(uint64_t);
void cg_checkpoint(Cpu *);
int cg_try_service(Cpu *, uint32_t);
int cg_checkpoint_host_call(Cpu *, uint64_t);
void cg_stop_check(Cpu *);
CG_EXPORT const CgDescriptor *cg_describe(void);
CG_EXPORT void cg_enter(CgCall *);
CG_EXPORT void cg_enter_fused(CgCall *);
CG_EXPORT void cg_enter_leased(CgCall *, CgLeaseService);
CG_EXPORT void cg_enter_recorded(CgCall *, CgLeaseService, CgRecorderService);

_Static_assert(sizeof(CgRecorderReceipt) == 16, "recorder receipt ABI");
_Static_assert(offsetof(CgRecorderReceipt, result) == 8, "recorder result ABI");
_Static_assert(sizeof(CgReply) == 272, "reply ABI");
_Static_assert(offsetof(CgCall, stop) == 32, "stop ABI");
_Static_assert(offsetof(CgCall, reply) == 56, "call ABI");
_Static_assert(offsetof(CgCall, ticks) == 328, "integer services ABI");
_Static_assert(sizeof(CgCall) == 352, "call size ABI");
_Static_assert(offsetof(CgDescriptor, patches) == 48, "patches ABI");
_Static_assert(sizeof(CgDescriptor) == 64, "descriptor ABI");
_Static_assert(sizeof(CgImagePatch) == 16, "patch word ABI");
_Static_assert(sizeof(CgModule) == 32, "module ABI");
_Static_assert(sizeof(CgHash) == 16, "hash ABI");
_Static_assert(offsetof(CgDispatch, prepare) == 104, "fused dispatch prepare ABI");
_Static_assert(sizeof(CgDispatch) == 120, "fused dispatch ABI");
_Static_assert(sizeof(_Atomic uint32_t) == 4, "stop atomic ABI");
_Static_assert(sizeof(jmp_buf) >= 64, "private native continuation storage");

_Static_assert(sizeof(CgServiceLease) == 16, "leased service ABI");
