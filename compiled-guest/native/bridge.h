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
typedef struct {
    Cpu *cpu;
    uint64_t entry;
    const uint64_t *overrides;
    size_t override_count;
    const _Atomic uint32_t *stop;
    void *context;
    CgCallback callback;
    CgReply reply;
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

typedef struct CgFrame {
    CgCall *call;
    jmp_buf stop;
    struct CgFrame *previous;
    fenv_t caller_fp;
} CgFrame;

extern _Thread_local CgFrame *cg_frame;
uint64_t cg_callback(Cpu *, uint32_t, uint64_t, uint64_t);
_Noreturn void cg_fault(Cpu *, const char *, ...);
GuestFn cg_lookup(uint64_t);
CG_EXPORT const CgDescriptor *cg_describe(void);
CG_EXPORT void cg_enter(CgCall *);

_Static_assert(sizeof(CgReply) == 272, "reply ABI");
_Static_assert(offsetof(CgCall, stop) == 32, "stop ABI");
_Static_assert(offsetof(CgCall, reply) == 56, "call ABI");
_Static_assert(sizeof(CgCall) == 328, "call size ABI");
_Static_assert(offsetof(CgDescriptor, patches) == 48, "patches ABI");
_Static_assert(sizeof(CgDescriptor) == 64, "descriptor ABI");
_Static_assert(sizeof(CgImagePatch) == 16, "patch word ABI");
_Static_assert(sizeof(CgModule) == 32, "module ABI");
_Static_assert(sizeof(CgHash) == 16, "hash ABI");
_Static_assert(sizeof(_Atomic uint32_t) == 4, "stop atomic ABI");
_Static_assert(sizeof(jmp_buf) >= 64, "private native continuation storage");
