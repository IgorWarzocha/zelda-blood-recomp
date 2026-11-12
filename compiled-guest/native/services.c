#include "bridge.h"
#include "patches.h"

// Profiling is not installed in this execution bridge. The generated entry
// checks remain disabled; no C host/runtime subsystem is linked.
volatile int g_fnprof;
uint8_t rt_patch_on[RT_PATCH_COUNT > 0 ? RT_PATCH_COUNT : 1];

void fnprof_hit(uint64_t address, uint64_t lr, uint64_t x0) {
    (void)address; (void)lr; (void)x0;
    cg_fault(cg_frame->call->cpu, "unexpected generated-code profiler entry");
}

void rt_svc(Cpu *c, uint32_t imm, uint64_t pc) { cg_callback(c, 2, imm, pc); }
void rt_spin_gate(Cpu *c, uint64_t head) { cg_callback(c, 3, head, 0); }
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
