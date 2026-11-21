#include "bridge.h"
#include "guest_jump.h"
#include "fiber.h"
#include "fp_env.h"
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <stdatomic.h>

_Thread_local CgFrame *cg_frame;

__attribute__((noinline)) void cg_stop_check(Cpu *c) {
    uint32_t stop = atomic_load_explicit(cg_frame->call->stop, memory_order_relaxed);
    if (stop) {
        cg_frame->call->reply.kind = 1;
        cg_frame->call->reply.code = stop;
        longjmp(cg_frame->stop, 1);
    }
    (void)c;
}

uint64_t cg_callback(Cpu *c, uint32_t tag, uint64_t a, uint64_t b) {
    cg_stop_check(c);
    if (tag == 1) ++cg_frame->counters.host_calls;
    if (tag == 2) ++cg_frame->counters.svc;
    if (tag == 3) ++cg_frame->counters.spin;
    CgCall *call = cg_frame->call;
    CgReply reply = {0};
    fenv_t guest_fp;
    fegetenv(&guest_fp);
    cg_host_fp();
    call->callback(call->context, c, tag, a, b, &reply);
    cg_guest_fp(c, &guest_fp);
    if (tag == 9) {
        const CgDispatch *dispatch = (const CgDispatch *)(uintptr_t)a;
        if (dispatch->dispatched) ++cg_frame->counters.host_calls;
        else if (dispatch->remaining_ns <= 250000)
            cg_frame->checkpoint_after_ns = dispatch->start_ns + dispatch->remaining_ns;
    }
    // Only C frames are abandoned: the Rust callback has already returned.
    if (reply.kind == 3) {
        if (tag != 1 && tag != 8 &&
            !(tag == 9 && ((const CgDispatch *)(uintptr_t)a)->dispatched)) {
            if (reply.value) cg_fiber_release((CgFiber *)(uintptr_t)reply.value);
            cg_fault(c, "fiber switch requested outside SDK switch or fiber return");
        }
        cg_fiber_switch(c, (CgFiber *)(uintptr_t)reply.value);
        return c->x[0];
    }
    if (reply.kind) {
        call->reply = reply;
        longjmp(cg_frame->stop, 1);
    }
    return reply.value;
}

_Noreturn void cg_fault(Cpu *c, const char *format, ...) {
    cg_host_fp();
    CgReply *reply = &cg_frame->call->reply;
    reply->kind = 2;
    va_list ap;
    va_start(ap, format);
    vsnprintf(reply->message, sizeof reply->message, format, ap);
    va_end(ap);
    (void)c;
    longjmp(cg_frame->stop, 1);
}

static int host_address(uint64_t pc) {
    return (pc >= UINT64_C(0x7020000000) && pc < UINT64_C(0x7020100000) && !(pc & 15)) ||
           cg_overridden(pc);
}

void rt_dispatch(Cpu *c) {
    // Classification reads immutable policy only. Admission still happens
    // before either host code or a guest target executes.
    if (cg_frame->fused_dispatch && c->pc != CG_RET_HOST && host_address(c->pc)) {
        if (cg_checkpoint_host_call(c, c->pc)) return;
    } else {
        cg_checkpoint(c);
    }
    uint64_t pc = c->pc;
    if (pc == CG_RET_HOST)
        cg_fault(c, "guest jumped to return-to-host sentinel");
    if (host_address(pc)) {
        cg_callback(c, 1, pc, 0);
        return;
    }
    GuestFn fn = cg_cached_lookup(pc);
    if (!fn) cg_fault(c, "no compiled function at %#llx (lr %#llx)",
                     (unsigned long long)pc, (unsigned long long)c->x[30]);
    // Clang keeps indirect guest tail dispatch from accumulating native frames.
    __attribute__((musttail)) return fn(c);
}

// A guest fiber can resume on another OS thread. A separate non-inlined call
// must re-read TLS, rather than using an address cached before the stack swap.
static __attribute__((noinline)) void leave_frame(CgFrame *frame, CgFrame *saved_base) {
    cg_frame = frame->previous;
    if (cg_base == frame) cg_base = saved_base;
}

static void enter(CgCall *call, int fused_dispatch, CgLeaseService service,
                  CgRecorderService recorder) {
    Cpu *c = call->cpu;
    const uint64_t pc = c->pc, lr = c->x[30];
    volatile RtGuestJump *saved_jumps = c->guest_jumps;
    CgFrame frame = {.call = call, .previous = cg_frame,
                     .fused_dispatch = fused_dispatch, .lease_service = service,
                     .recorder_service = recorder};
    fegetenv(&frame.caller_fp);
    CgFrame *saved_base = cg_base;
    cg_frame = &frame;
    if (!cg_current && !frame.previous) cg_base = &frame;
    c->guest_jumps = NULL;
    c->pc = call->entry;
    c->x[30] = CG_RET_HOST;
    fesetenv(FE_DFL_ENV);
    rt_fpcr_sync(c);
    if (!setjmp(frame.stop)) {
        rt_dispatch(c);
        cg_fiber_returned(c);
    }
    call->reply.value = call->reply.kind ? c->pc : c->x[0];
    c->guest_jumps = saved_jumps;
    c->pc = pc;
    c->x[30] = lr;
    fesetenv(&frame.caller_fp);
    leave_frame(&frame, saved_base);
}

// Existing consumers keep the original callback protocol. Updated Rust loaders
// negotiate the fused callback by selecting the additional entry symbol.
void cg_enter(CgCall *call) { enter(call, 0, NULL, NULL); }
void cg_enter_fused(CgCall *call) { enter(call, 1, NULL, NULL); }
void cg_enter_leased(CgCall *call, CgLeaseService service) { enter(call, 1, service, NULL); }
void cg_enter_recorded(CgCall *call, CgLeaseService service, CgRecorderService recorder) {
    enter(call, 1, service, recorder);
}

void rt_guest_jump_link(Cpu *c, volatile RtGuestJump *jump, jmp_buf *host, uint64_t pc) {
    volatile RtGuestJump *volatile *link = &c->guest_jumps;
    while (*link && *link != jump) link = &(*link)->previous;
    if (*link) *link = jump->previous;
    jump->host = host;
    jump->previous = c->guest_jumps;
    jump->pc = pc;
    jump->sp = c->sp;
    c->guest_jumps = jump;
}

void rt_guest_longjmp(Cpu *c) {
    for (volatile RtGuestJump *jump = c->guest_jumps; jump; jump = jump->previous) {
        if (jump->pc == c->pc && jump->sp == c->sp) {
            c->guest_jumps = jump;
            longjmp(*jump->host, 1);
        }
    }
    cg_fault(c, "guest longjmp has no live continuation (sp %#llx)",
             (unsigned long long)c->sp);
}
