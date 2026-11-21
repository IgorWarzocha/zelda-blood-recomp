#include "fiber.h"
#include <errno.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>

#define HOST_STACK (256u << 20)

struct CgFiber {
    Cpu cpu;
    CgCall call;
    CgFrame *root;
    void *saved_sp, *mapping;
    size_t mapping_size;
    uint64_t address;
    const void *owner;
    _Atomic uint32_t references, running, finished;
};

static const int owner;
_Thread_local CgFrame *cg_base;
_Thread_local CgFiber *cg_current;
static _Thread_local CgFiber *leaving;
static _Thread_local void *base_sp;

void cg_fiber_unref(CgFiber *fiber) {
    if (atomic_fetch_sub_explicit(&fiber->references, 1, memory_order_acq_rel) == 1) {
        munmap(fiber->mapping, fiber->mapping_size);
        free(fiber);
    }
}

int cg_fiber_claim(CgFiber *fiber) {
    if (atomic_load_explicit(&fiber->finished, memory_order_acquire)) return 2;
    uint32_t expected = 0;
    if (!atomic_compare_exchange_strong_explicit(&fiber->running, &expected, 1,
                                                 memory_order_acq_rel, memory_order_acquire)) return 1;
    atomic_fetch_add_explicit(&fiber->references, 1, memory_order_relaxed);
    // Completion may race the first finished read while the caller is paused
    // before its CAS. A successful claim must check completion again.
    if (atomic_load_explicit(&fiber->finished, memory_order_acquire)) {
        cg_fiber_release(fiber);
        return 2;
    }
    return 0;
}

void cg_fiber_release(CgFiber *fiber) {
    atomic_store_explicit(&fiber->running, 0, memory_order_release);
    cg_fiber_unref(fiber);
}

uint32_t cg_fiber_status(const CgFiber *fiber) {
    return atomic_load_explicit(&fiber->running, memory_order_acquire) |
           (atomic_load_explicit(&fiber->finished, memory_order_acquire) << 1);
}

uint64_t cg_fiber_current(void) { return cg_current ? cg_current->address : 0; }

int cg_fiber_finalize(CgFiber *fiber) {
    if (atomic_load_explicit(&fiber->running, memory_order_acquire)) return 1;
    cg_fiber_unref(fiber);
    return 0;
}

// The departing context remains claimed until execution is off its stack.
static __attribute__((noinline)) void resumed(void) {
    CgFiber *previous = leaving;
    leaving = NULL;
    if (previous) cg_fiber_release(previous);
    rt_fpcr_sync(cg_current ? &cg_current->cpu : cg_base->call->cpu);
}

static void rebind(CgFiber *fiber) {
    const CgCall *base = cg_base->call;
    fiber->call.overrides = base->overrides;
    fiber->call.override_count = base->override_count;
    fiber->call.stop = base->stop;
    fiber->call.context = base->context;
    fiber->call.callback = base->callback;
    fiber->call.ticks = base->ticks;
    fiber->call.tick_hz = base->tick_hz;
    fiber->call.pacga = base->pacga;
    if (fiber->root) {
        fiber->root->checkpoint_after_ns = 0;
        memset(fiber->root->override_cache, 0, sizeof fiber->root->override_cache);
        fiber->root->fused_dispatch = cg_base->fused_dispatch;
        fiber->root->lease_service = cg_base->lease_service;
        fiber->root->recorder_service = cg_base->recorder_service;
    }
}

static void switch_context(Cpu *from_cpu, CgFiber *to) {
    CgFiber *from = cg_current;
    Cpu *next = to ? &to->cpu : cg_base->call->cpu;
    next->tpidr = from_cpu->tpidr;
    next->tpidrro = from_cpu->tpidrro;
    next->fpcr = from_cpu->fpcr;
    next->fpsr = from_cpu->fpsr;
    next->excl_addr = UINT64_MAX;
    next->thread = from_cpu->thread;
    if (from) from->root = cg_frame;
    if (to) rebind(to);
    void **save = from ? &from->saved_sp : &base_sp;
    void *load = to ? to->saved_sp : base_sp;
    leaving = from;
    cg_current = to;
    cg_frame = to ? to->root : cg_base;
    cg_swap_stack(save, load);
    // Read only TLS after resuming: this may now be a different native thread.
    resumed();
}

static __attribute__((noinline)) void check_resumed_root(void) {
    if (cg_frame->call->reply.kind) longjmp(cg_frame->stop, 1);
}

void cg_fiber_switch(Cpu *c, CgFiber *to) {
    const char *error = NULL;
    if (!cg_base || !cg_frame || cg_frame->previous)
        error = "fiber switch from nested guest entry is unsupported";
    else if (to && (to->owner != &owner || !atomic_load_explicit(&to->running, memory_order_acquire)))
        error = "fiber switch target is not reserved by this library";
    else if (!to && !cg_current)
        error = "SwitchToFiber(NULL) outside a fiber";
    if (error) {
        if (to) cg_fiber_release(to);
        cg_fault(c, "%s", error);
    }
    switch_context(c, to);
    check_resumed_root();
}

void cg_fiber_returned(Cpu *c) {
    if (!cg_current || cg_frame->call != &cg_current->call) return;
    atomic_store_explicit(&cg_current->finished, 1, memory_order_release);
    cg_callback(c, 8, cg_current->address, c->x[0]);
    cg_fault(c, "finished fiber resumed or return handler did not switch");
}

static __attribute__((noinline)) _Noreturn void finish_fiber(CgFiber *fiber) {
    // Faults and ExitThread leave this C-only stack through the current base.
    atomic_store_explicit(&fiber->finished, 1, memory_order_release);
    cg_base->call->reply = fiber->call.reply;
    cg_base->call->cpu->pc = fiber->call.reply.value;
    switch_context(&fiber->cpu, NULL);
    abort();
}

static _Noreturn void fiber_main(void *argument) {
    CgFiber *fiber = argument;
    resumed();
    if (cg_base->recorder_service)
        cg_enter_recorded(&fiber->call, cg_base->lease_service, cg_base->recorder_service);
    else if (cg_base->lease_service) cg_enter_leased(&fiber->call, cg_base->lease_service);
    else if (cg_base->fused_dispatch) cg_enter_fused(&fiber->call);
    else cg_enter(&fiber->call);
    finish_fiber(fiber);
}

CgFiber *cg_fiber_new(const CgFiberSpec *spec, CgReply *reply) {
    if (!spec->address || !spec->entry || spec->size < 16 || spec->stack > UINT64_MAX - spec->size) {
        reply->kind = 2;
        strcpy(reply->message, "invalid guest fiber specification");
        return NULL;
    }
    CgFiber *fiber = calloc(1, sizeof *fiber);
    long page = sysconf(_SC_PAGESIZE);
    if (!fiber || page <= 0) {
        free(fiber);
        reply->kind = 2;
        strcpy(reply->message, "cannot allocate native fiber state");
        return NULL;
    }
    fiber->mapping_size = HOST_STACK + (size_t)page;
    fiber->mapping = mmap(NULL, fiber->mapping_size, PROT_READ | PROT_WRITE,
                         MAP_PRIVATE | MAP_ANONYMOUS | MAP_NORESERVE | MAP_STACK, -1, 0);
    if (fiber->mapping == MAP_FAILED || mprotect(fiber->mapping, (size_t)page, PROT_NONE)) {
        if (fiber->mapping != MAP_FAILED) munmap(fiber->mapping, fiber->mapping_size);
        free(fiber);
        reply->kind = 2;
        strcpy(reply->message, "cannot reserve guarded native fiber stack");
        return NULL;
    }
    fiber->owner = &owner;
    fiber->address = spec->address;
    fiber->cpu.sp = (spec->stack + spec->size) & ~UINT64_C(15);
    fiber->cpu.x[0] = spec->argument;
    fiber->cpu.excl_addr = UINT64_MAX;
    fiber->call.cpu = &fiber->cpu;
    fiber->call.entry = spec->entry;
    atomic_init(&fiber->references, 1);
    atomic_init(&fiber->running, 0);
    atomic_init(&fiber->finished, 0);
    uintptr_t top = ((uintptr_t)fiber->mapping + fiber->mapping_size) & ~(uintptr_t)15;
    uint64_t *words = (uint64_t *)(top - 80);
    words[0] = 0x037f; words[1] = 0x1f80;
    words[2] = 0; words[3] = 0;
    words[4] = (uintptr_t)fiber;
    words[5] = (uintptr_t)fiber_main;
    words[6] = 0; words[7] = 0;
    words[8] = (uintptr_t)cg_stack_entry; words[9] = 0;
    fiber->saved_sp = words;
    return fiber;
}
