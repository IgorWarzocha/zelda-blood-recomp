#include "bridge.h"
#include "patches.h"
#include <string.h>

// Profiling is not installed in this execution bridge. The generated entry
// checks remain disabled; no C host/runtime subsystem is linked.
volatile int g_fnprof;
uint8_t rt_patch_on[RT_PATCH_COUNT > 0 ? RT_PATCH_COUNT : 1];

typedef struct { const char *name, *env; uint32_t default_on; } CgPatchSet;
typedef struct {
    uint32_t version, count;
    const CgPatchSet *sets;
    uint64_t page;
    uint32_t scene_set, scene_offset;
} CgPatchTable;
#define PATCH_SET(i, name, env, on) {#name, env, on},
static const CgPatchSet patch_sets[] = {
#if RT_PATCH_COUNT
    RT_PATCH_SETS(PATCH_SET)
#else
    {0, 0, 0}
#endif
};
#undef PATCH_SET
#ifdef RT_PATCH_SCENE_SET
static const CgPatchTable patch_table = {2, RT_PATCH_COUNT, patch_sets, RT_PATCH_PAGE,
    RT_PATCH_SCENE_SET, RT_PATCH_SCENE_OFFSET};
#else
static const CgPatchTable patch_table = {2, RT_PATCH_COUNT, patch_sets, RT_PATCH_PAGE,
    UINT32_MAX, 0};
#endif

CG_EXPORT const CgPatchTable *cg_patch_table(void) { return &patch_table; }

// Called by the exclusive library owner before any guest worker enters.
CG_EXPORT int cg_configure_patches(const uint8_t *flags, size_t count) {
    if (count != RT_PATCH_COUNT || (count && !flags)) return 0;
    for (size_t i = 0; i < count; ++i) if (flags[i] > 1) return 0;
    for (size_t i = 0; i < count; ++i) rt_patch_on[i] = flags[i];
    return 1;
}

uint64_t rt_scene_projection_phase(uint64_t manager, uint64_t view, uint64_t kind,
                                   const uint16_t layout[8]) {
    const uint16_t *l = layout;
    if (LD32(manager + l[1]) != l[0] || LD64(manager + l[2]) != view)
        return 0;
    const uint64_t companion = view + l[3];
    if (!(LD8(companion + l[4]) & 1))
        return 0;
    const uint64_t first_kind = LD64(view + l[5]);
    const uint64_t second_kind = LD64(companion + l[5]);
    if (!kind || !first_kind || !second_kind
        || LD64(first_kind + l[6]) != kind || LD64(second_kind + l[6]) != kind)
        return 0;
    const uint64_t projection = view + l[7];
    if (memcmp((const void *)(uintptr_t)view, (const void *)(uintptr_t)companion, 48)
        || memcmp((const void *)(uintptr_t)projection,
                  (const void *)(uintptr_t)(companion + l[7]), 64))
        return 0;
    // Accept only the conventional symmetric perspective used by the two
    // main camera consumers. P[3,2] = -1, so only P[0,2]/P[1,2] need change.
    for (unsigned i = 0; i < 16; i++) {
        uint32_t w = LD32(projection + i * 4);
        if ((w & UINT32_C(0x7f800000)) == UINT32_C(0x7f800000)
            || ((i == 0 || i == 5) && (w == 0 || w >> 31)))
            return 0;
        if (i == 14 ? w != UINT32_C(0xbf800000)
                    : (i != 0 && i != 5 && i != 10 && i != 11 && (w << 1) != 0))
            return 0;
    }
    // Halton(2,3), 18 phases at Quality (8*(1920/1280)^2), packed
    // P02=-2*jx/1280 and P12=+2*jy/720. Binary32 words avoid changing
    // the active guest FP environment to calculate each phase.
    static const uint64_t phases[] = {
        UINT64_C(0xb9f2b9d600000000), UINT64_C(0x39f2b9d639cccccd),
        UINT64_C(0xba8d9712b9cccccd), UINT64_C(0xb921d13a3a19999a),
        UINT64_C(0x3a4a4588b94ccccd), UINT64_C(0xba4a4588394ccccd),
        UINT64_C(0x3921d13aba19999a), UINT64_C(0x3a8d97123a333333),
        UINT64_C(0xbaa88f47b8cccccd), UINT64_C(0xb9bcc96e3999999a),
        UINT64_C(0x3a14551fba000000), UINT64_C(0xba801af83a000000),
        UINT64_C(0xb857c1a2b999999a), UINT64_C(0x3a653dbc38cccccd),
        UINT64_C(0xba2f4d54ba333333), UINT64_C(0x3986d9053a400000),
        UINT64_C(0x3a9b132cb84ccccd), UINT64_C(0xba9b132c39b33333),
    };
    static _Atomic uint32_t sequence;
    uint32_t phase = atomic_fetch_add_explicit(&sequence, 1, memory_order_relaxed);
    return phases[phase % (sizeof(phases) / sizeof(*phases))];
}

void fnprof_hit(uint64_t address, uint64_t lr, uint64_t x0) {
    (void)address; (void)lr; (void)x0;
    cg_fault(cg_frame->call->cpu, "unexpected generated-code profiler entry");
}

void rt_svc(Cpu *c, uint32_t imm, uint64_t pc) {
    if (!cg_try_service(c, imm)) cg_callback(c, 2, imm, pc);
}
void rt_spin_gate(Cpu *c, uint64_t head) { cg_callback(c, 3, head, 0); }
int rt_try_zero_pair(Cpu *c, uint64_t address) {
    return cg_callback(c, 10, address, 0) != 0;
}
uint64_t rt_ticks(void) {
    CgCall *call = cg_frame->call;
    ++cg_frame->counters.ticks;
    if (!call->ticks) return cg_callback(call->cpu, 4, 0, 0);
    cg_checkpoint(call->cpu);
    return call->ticks();
}
uint32_t rt_tick_hz(void) {
    Cpu *c = cg_frame->call->cpu;
    CgCall *call = cg_frame->call;
    ++cg_frame->counters.tick_hz;
    if (call->tick_hz) cg_checkpoint(c);
    uint64_t hz = call->tick_hz ? call->tick_hz() : cg_callback(c, 5, 0, 0);
    if (!hz || hz > UINT32_MAX) cg_fault(c, "invalid guest counter frequency");
    return (uint32_t)hz;
}
uint64_t rt_pacga(uint64_t data, uint64_t modifier) {
    CgCall *call = cg_frame->call;
    ++cg_frame->counters.pacga;
    if (!call->pacga) return cg_callback(call->cpu, 6, data, modifier);
    cg_checkpoint(call->cpu);
    return call->pacga(data, modifier);
}
uint64_t rt_ticks_to_ns(uint64_t ticks) {
    return (__uint128_t)ticks * UINT64_C(1000000000) / rt_tick_hz();
}
uint64_t rt_ns_to_ticks(uint64_t ns) {
    return (__uint128_t)ns * rt_tick_hz() / UINT64_C(1000000000);
}
void rt_brk(Cpu *c, uint32_t imm, uint64_t pc) {
    c->pc = pc;
    cg_fault(c, "guest BRK %#x", imm);
}
void rt_udf(Cpu *c, uint64_t pc) {
    c->pc = pc;
    cg_fault(c, "guest undefined instruction");
}
