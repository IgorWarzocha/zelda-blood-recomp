// The machine boundary between Blood and the lifted game library.
//
// Guest code runs on a stack of its own. When it needs the host, the bridge's
// callback parks that stack and returns to whoever called zg_run, so the host
// is an ordinary loop and never runs underneath guest frames.

#define _GNU_SOURCE
#include <dlfcn.h>
#include <execinfo.h>
#include <signal.h>
#include <stdatomic.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <time.h>

typedef struct {
    uint64_t x[32];
    uint64_t sp, pc;
    uint8_t rest[1024 - 34 * 8];
} Cpu;

typedef struct {
    uint64_t value;
    uint32_t kind; // 0 ok, 1 stopped, 2 fault, 3 switch fiber
    uint32_t code;
    uint8_t message[256];
} Reply;

typedef struct Call {
    Cpu *cpu;
    uint64_t entry;
    const uint64_t *overrides;
    size_t override_count;
    const _Atomic uint32_t *stop;
    void *context;
    void (*callback)(void *, Cpu *, uint32_t, uint64_t, uint64_t, Reply *);
    Reply reply;
    uint64_t (*ticks)(void);
    uint32_t (*tick_hz)(void);
    uint64_t (*pacga)(uint64_t, uint64_t);
} Call;

typedef struct {
    uint64_t counters[10];
    uint64_t start_ns, remaining_ns, address;
    uint32_t (*prepare)(void *);
    uint32_t dispatched;
} Dispatch;

typedef struct {
    const char *name;
    uint64_t base, size, count;
} Module;

typedef struct {
    uint32_t version, cpu_size, cpu_align, module_count;
    const Module *modules;
    size_t hash_count;
    const void *hashes;
    size_t patch_count;
    const void *patches;
    uint64_t tick_hz;
} Descriptor;

typedef struct {
    const char *name, *env;
    uint32_t default_on;
} PatchSet;

typedef struct {
    uint32_t version, count;
    const PatchSet *sets;
    uint64_t page;
    uint32_t scene_set, scene_offset; // version 2
} PatchTable;

_Static_assert(sizeof(Cpu) == 1024, "Cpu");
_Static_assert(sizeof(Reply) == 272, "Reply");
_Static_assert(offsetof(Call, reply) == 56 && sizeof(Call) == 352, "Call");
_Static_assert(offsetof(Dispatch, prepare) == 104 && sizeof(Dispatch) == 120, "Dispatch");

// ---- the one loaded library -------------------------------------------------

static struct {
    void *handle;
    const Descriptor *(*describe)(void);
    void (*enter)(Call *);
    const PatchTable *(*patch_table)(void);
    int32_t (*configure_patches)(const uint8_t *, size_t);
    void *(*fiber_new)(const void *, Reply *);
    int32_t (*fiber_finalize)(void *);
    int32_t (*fiber_claim)(void *);
    void (*fiber_release)(void *);
    uint32_t (*fiber_status)(const void *);
    uint64_t (*fiber_current)(void);
    uint64_t tick_hz;
    uint64_t epoch_ns;
    uint64_t *overrides;
    size_t override_count;
    _Atomic uint32_t stop;
} lib;

static uint64_t monotonic_ns(void) {
    struct timespec now;
    clock_gettime(CLOCK_MONOTONIC, &now);
    return (uint64_t)now.tv_sec * 1000000000u + (uint64_t)now.tv_nsec;
}

uint64_t zg_ticks(void) {
    return (uint64_t)((unsigned __int128)(monotonic_ns() - lib.epoch_ns) * lib.tick_hz / 1000000000u);
}

static uint32_t tick_hz(void) { return (uint32_t)lib.tick_hz; }

static void say(uint8_t *out, size_t cap, const char *text) {
    if (cap == 0) return;
    size_t n = text ? strlen(text) : 0;
    if (n >= cap) n = cap - 1;
    memcpy(out, text, n);
    out[n] = 0;
}

static void watch_crashes(void);

// 0, or -1 with a reason. epoch_ns is where guest time starts.
int32_t zg_open(const char *path, uint64_t epoch_ns, uint8_t *why, size_t cap) {
    lib.handle = dlopen(path, RTLD_NOW | RTLD_LOCAL);
    if (!lib.handle) {
        say(why, cap, dlerror());
        return -1;
    }
    const struct { const char *name; void *slot; } wanted[] = {
        {"cg_describe", &lib.describe},
        {"cg_enter_fused", &lib.enter},
        {"cg_patch_table", &lib.patch_table},
        {"cg_configure_patches", &lib.configure_patches},
        {"cg_fiber_new", &lib.fiber_new},
        {"cg_fiber_finalize", &lib.fiber_finalize},
        {"cg_fiber_claim", &lib.fiber_claim},
        {"cg_fiber_release", &lib.fiber_release},
        {"cg_fiber_status", &lib.fiber_status},
        {"cg_fiber_current", &lib.fiber_current},
    };
    for (size_t i = 0; i < sizeof(wanted) / sizeof(wanted[0]); i++) {
        void *found = dlsym(lib.handle, wanted[i].name);
        if (!found) {
            say(why, cap, dlerror());
            return -1;
        }
        memcpy(wanted[i].slot, &found, sizeof(found));
    }
    const Descriptor *d = lib.describe();
    if (!d || d->version != 4 || d->cpu_size != sizeof(Cpu) || d->cpu_align != 16) {
        say(why, cap, "built for a different host");
        return -1;
    }
    lib.tick_hz = d->tick_hz;
    lib.epoch_ns = epoch_ns;
    watch_crashes();
    return 0;
}

// The descriptor and the patch table live as long as the process.
uint64_t zg_describe(void) { return (uint64_t)lib.describe(); }
uint64_t zg_patch_table(void) { return (uint64_t)lib.patch_table(); }
int32_t zg_configure_patches(const uint8_t *on, size_t count) { return lib.configure_patches(on, count); }
size_t zg_text(uint64_t address, uint8_t *out, size_t cap) {
    const char *text = (const char *)address;
    size_t n = text ? strnlen(text, cap) : 0;
    memcpy(out, text, n);
    return n;
}
// The sorted guest addresses the host answers itself. Once, before any lane.
void zg_answer(const uint64_t *addresses, size_t count) {
    lib.overrides = malloc(count * sizeof(uint64_t) + 1);
    memcpy(lib.overrides, addresses, count * sizeof(uint64_t));
    lib.override_count = count;
}
// Every guest thread stops at its next dispatch, spin, service call or poll.
void zg_stop(uint32_t code) { atomic_store_explicit(&lib.stop, code ? code : 1, memory_order_relaxed); }

// ---- lanes ------------------------------------------------------------------

enum { FINISHED = 0, HOST_CALL = 1, CHECKPOINT = 7, FUSED = 9 };

typedef struct {
    Cpu cpu; // the registers the host sees; a fiber's are copied in and out
    // The event the guest is parked on, and the answer it is waiting for.
    uint64_t a, b;
    uint32_t tag;
    uint32_t depth;
    Reply reply;
    // Private to this file.
    Cpu *live; // null until something ran
    void *host_sp, *guest_sp;
    uint8_t *stack;
    size_t stack_bytes;
} Lane;

_Static_assert(offsetof(Lane, reply) == 1048 && offsetof(Lane, live) == 1320, "Lane");
_Static_assert(sizeof(Lane) == 1360, "Lane");

// The registers a call, a service call or a fault report can involve.
enum { SHARED_BYTES = 512 + 8 * 16 };

void zg_swap(void **save, void *load);
__asm__(
    ".text\n.p2align 4\n.globl zg_swap\n.hidden zg_swap\n.type zg_swap,@function\n"
    "zg_swap:\n"
    "  push %rbp\n  push %rbx\n  push %r12\n  push %r13\n  push %r14\n  push %r15\n"
    "  mov %rsp, (%rdi)\n"
    "  mov %rsi, %rsp\n"
    "  pop %r15\n  pop %r14\n  pop %r13\n  pop %r12\n  pop %rbx\n  pop %rbp\n"
    "  ret\n"
    ".size zg_swap, .-zg_swap\n"
    // First arrival on a new stretch of guest stack: r12 lane, r13 call.
    ".p2align 4\n.hidden zg_begin\n.type zg_begin,@function\n"
    "zg_begin:\n"
    "  mov %r12, %rdi\n  mov %r13, %rsi\n  xor %ebp, %ebp\n  call zg_body\n  ud2\n"
    ".size zg_begin, .-zg_begin\n");
extern char zg_begin[] __attribute__((visibility("hidden")));

// What the thread itself left in `lane->cpu`, kept at the top of its stack
// while a fiber's registers are there.
typedef struct {
    uint8_t registers[SHARED_BYTES];
    uint64_t kept;
} Aside;

static Aside *aside(Lane *lane) {
    return (Aside *)(lane->stack + lane->stack_bytes - sizeof(Aside));
}

// Park the guest on an event and come back with the host's reply.
static void ask(Lane *lane, Cpu *cpu, uint32_t tag, uint64_t a, uint64_t b, Reply *out) {
    lane->tag = tag;
    lane->a = a;
    lane->b = b;
    lane->live = cpu;
    Aside *own = aside(lane);
    if (cpu != &lane->cpu) {
        if (!own->kept) {
            memcpy(own->registers, &lane->cpu, SHARED_BYTES);
            own->kept = 1;
        }
        memcpy(&lane->cpu, cpu, SHARED_BYTES);
    }
    zg_swap(&lane->guest_sp, lane->host_sp);
    if (cpu != &lane->cpu) {
        memcpy(cpu, &lane->cpu, SHARED_BYTES);
        if (lane->reply.kind == 3 && lane->reply.value == 0) {
            memcpy(&lane->cpu, own->registers, SHARED_BYTES);
            own->kept = 0;
        }
    }
    out->value = lane->reply.value;
    out->kind = lane->reply.kind;
    out->code = lane->reply.code;
    if (out->kind == 2) memcpy(out->message, lane->reply.message, sizeof(out->message));
}

static void callback(void *context, Cpu *cpu, uint32_t tag, uint64_t a, uint64_t b, Reply *out) {
    Lane *lane = context;
    if (tag != FUSED) {
        ask(lane, cpu, tag, a, b, out);
        return;
    }
    // A checkpoint and the host call behind it, as two plain events.
    Dispatch *dispatch = (Dispatch *)a;
    ask(lane, cpu, CHECKPOINT, 0, 0, out);
    if (out->kind != 0) return;
    dispatch->remaining_ns = out->value;
    if (cpu->pc != dispatch->address) return;
    uint32_t stop = dispatch->prepare(dispatch);
    if (stop != 0) {
        out->kind = 1;
        out->code = stop;
        return;
    }
    dispatch->dispatched = 1;
    ask(lane, cpu, HOST_CALL, dispatch->address, 0, out);
}

__attribute__((used, visibility("hidden"), noreturn)) void zg_body(Lane *lane, Call *call) {
    lib.enter(call);
    lane->live = call->cpu;
    if (call->cpu != &lane->cpu) memcpy(&lane->cpu, call->cpu, SHARED_BYTES);
    lane->tag = FINISHED;
    lane->reply = call->reply;
    zg_swap(&lane->guest_sp, lane->host_sp);
    __builtin_unreachable();
}

int32_t zg_lane_open(Lane *lane, uint64_t stack_bytes) {
    memset(lane, 0, sizeof(*lane));
    uint8_t *stack = mmap(NULL, stack_bytes, PROT_READ | PROT_WRITE,
                          MAP_PRIVATE | MAP_ANONYMOUS | MAP_NORESERVE | MAP_STACK, -1, 0);
    if (stack == MAP_FAILED) return -1;
    if (mprotect(stack, 4096, PROT_NONE) != 0) {
        munmap(stack, stack_bytes);
        return -1;
    }
    lane->stack = stack;
    lane->stack_bytes = stack_bytes;
    lane->guest_sp = aside(lane);
    return 0;
}

void zg_lane_close(Lane *lane) { munmap(lane->stack, lane->stack_bytes); }

// Set up a call beneath whatever the guest is parked on. Returns the stack
// position to give back to zg_end once the call has finished.
uint64_t zg_begin_call(Lane *lane, uint64_t entry) {
    uintptr_t outer = (uintptr_t)lane->guest_sp;
    Call *call = (Call *)((outer - 256 - sizeof(Call)) & ~(uintptr_t)63);
    memset(call, 0, sizeof(*call));
    // Only the outermost call may start on a lane that has moved since.
    if (lane->depth == 0) lane->live = &lane->cpu;
    if (lane->live != &lane->cpu) memcpy(lane->live, &lane->cpu, SHARED_BYTES);
    call->cpu = lane->live;
    call->entry = entry;
    call->overrides = lib.overrides;
    call->override_count = lib.override_count;
    call->stop = &lib.stop;
    call->context = lane;
    call->callback = callback;
    call->ticks = zg_ticks;
    call->tick_hz = tick_hz;
    // r15 r14 r13 r12 rbx rbp, then where to go; zg_begin starts 16-aligned.
    uint64_t *sp = (uint64_t *)call - 9;
    sp[0] = 0;
    sp[1] = 0;
    sp[2] = (uint64_t)call;
    sp[3] = (uint64_t)lane;
    sp[4] = 0;
    sp[5] = 0;
    sp[6] = (uint64_t)zg_begin;
    sp[7] = 0;
    lane->guest_sp = sp;
    lane->depth += 1;
    return outer;
}

void zg_end_call(Lane *lane, uint64_t outer) {
    lane->guest_sp = (void *)outer;
    lane->depth -= 1;
}

// The lane whose guest is on this host thread right now.
static __thread Lane *volatile running;

// Run the guest until it finishes or needs something.
void zg_run(Lane *lane) {
    running = lane;
    zg_swap(&lane->host_sp, lane->guest_sp);
    running = NULL;
}

// ---- crashes ----------------------------------------------------------------

static const int CRASHES[] = {SIGSEGV, SIGBUS, SIGILL, SIGFPE};
static struct sigaction before[4];

// Say what there is to know, then leave it to whoever handled it before. The
// guest's registers may be a few instructions old: lifted code keeps some of
// them to itself between calls. The host's frames name the guest function.
static void crashed(int number, siginfo_t *info, void *context) {
    static _Atomic uint32_t taken;
    int i = 0;
    while (CRASHES[i] != number) i++;
    if (atomic_exchange(&taken, 1) == 0) {
        dprintf(2, "crash: signal %d at %p\n", number, info->si_addr);
        Lane *lane = running;
        if (lane) {
            const Cpu *cpu = lane->live ? lane->live : &lane->cpu;
            dprintf(2, "crash: guest pc %#lx sp %#lx\n", cpu->pc, cpu->sp);
            for (int r = 0; r < 31; r++) dprintf(2, "x%d %#lx%s", r, cpu->x[r], r % 4 == 3 || r == 30 ? "\n" : "  ");
        }
        void *frames[48];
        backtrace_symbols_fd(frames, backtrace(frames, 48), 2);
    }
    sigaction(number, &before[i], NULL);
    if (before[i].sa_flags & SA_SIGINFO) before[i].sa_sigaction(number, info, context);
    // Otherwise the same instruction fails again and reaches the old handler.
}

static void watch_crashes(void) {
    // The first use loads a library, which a crash is no time for.
    void *frame[1];
    backtrace(frame, 1);
    struct sigaction action = {.sa_sigaction = crashed, .sa_flags = SA_SIGINFO | SA_ONSTACK};
    sigemptyset(&action.sa_mask);
    for (int i = 0; i < 4; i++) sigaction(CRASHES[i], &action, &before[i]);
}

// ---- fibers -----------------------------------------------------------------

typedef struct {
    uint64_t address, entry, argument, stack, size;
} FiberSpec;

uint64_t zg_fiber_new(uint64_t address, uint64_t entry, uint64_t argument, uint64_t stack, uint64_t size) {
    FiberSpec spec = {address, entry, argument, stack, size};
    Reply reply = {0};
    return (uint64_t)lib.fiber_new(&spec, &reply);
}
int32_t zg_fiber_finalize(uint64_t fiber) { return lib.fiber_finalize((void *)fiber); }
int32_t zg_fiber_claim(uint64_t fiber) { return lib.fiber_claim((void *)fiber); }
void zg_fiber_release(uint64_t fiber) { lib.fiber_release((void *)fiber); }
uint32_t zg_fiber_status(uint64_t fiber) { return lib.fiber_status((void *)fiber); }
uint64_t zg_fiber_current(void) { return lib.fiber_current(); }
