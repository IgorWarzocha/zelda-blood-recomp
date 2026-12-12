use crate::{
    abi::{Call, Lease, Reply},
    fp,
    frame::{self, Frame},
    gateway::Action,
    services::{Control, fault},
};
use cpu::Cpu;
use std::mem::offset_of;
use std::{
    cell::Cell,
    ffi::c_void,
    ptr,
    sync::atomic::{AtomicU32, Ordering::*},
};

const HOST_STACK: usize = 256 << 20;
static OWNER: u8 = 0;

pub struct Fiber {
    cpu: Cpu,
    call: Call,
    root: *mut Frame,
    saved_sp: *mut c_void,
    mapping: *mut c_void,
    mapping_size: usize,
    address: u64,
    owner: *const u8,
    references: AtomicU32,
    running: AtomicU32,
    finished: AtomicU32,
}

#[repr(C)]
struct Spec {
    address: u64,
    entry: u64,
    argument: u64,
    stack: u64,
    size: u64,
}

thread_local! {
    static CURRENT: Cell<*mut Fiber> = const { Cell::new(ptr::null_mut()) };
    static LEAVING: Cell<*mut Fiber> = const { Cell::new(ptr::null_mut()) };
    static BASE_SP: Cell<*mut c_void> = const { Cell::new(ptr::null_mut()) };
}

unsafe extern "C" {
    fn bridge_stack_entry();
}

pub fn current() -> *mut Fiber {
    CURRENT.get()
}

#[unsafe(no_mangle)]
unsafe extern "C" fn cg_fiber_unref(fiber: *mut Fiber) {
    if (*fiber).references.fetch_sub(1, AcqRel) == 1 {
        libc::munmap((*fiber).mapping, (*fiber).mapping_size);
        libc::free(fiber.cast());
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn cg_fiber_claim(fiber: *mut Fiber) -> i32 {
    if (*fiber).finished.load(Acquire) != 0 {
        return 2;
    }
    if (*fiber)
        .running
        .compare_exchange(0, 1, AcqRel, Acquire)
        .is_err()
    {
        return 1;
    }
    (*fiber).references.fetch_add(1, Relaxed);
    // Completion may race the first finished read while the caller is paused
    // before the CAS. A successful claim must check it again.
    if (*fiber).finished.load(Acquire) != 0 {
        cg_fiber_release(fiber);
        return 2;
    }
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn cg_fiber_release(fiber: *mut Fiber) {
    (*fiber).running.store(0, Release);
    cg_fiber_unref(fiber);
}

#[unsafe(no_mangle)]
unsafe extern "C" fn cg_fiber_status(fiber: *const Fiber) -> u32 {
    (*fiber).running.load(Acquire) | ((*fiber).finished.load(Acquire) << 1)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn cg_fiber_current() -> u64 {
    let fiber = current();
    if fiber.is_null() { 0 } else { (*fiber).address }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn cg_fiber_finalize(fiber: *mut Fiber) -> i32 {
    if (*fiber).running.load(Acquire) != 0 {
        return 1;
    }
    cg_fiber_unref(fiber);
    0
}

// The departing context remains claimed until execution is off its stack.
// This function runs *after* either an initial stack entry or a transfer.
unsafe fn resumed() {
    let previous = LEAVING.replace(ptr::null_mut());
    if !previous.is_null() {
        cg_fiber_release(previous);
    }
    let fiber = current();
    fp::sync(if fiber.is_null() {
        (*(*frame::base()).call).cpu
    } else {
        &raw const (*fiber).cpu
    });
}

#[unsafe(no_mangle)]
unsafe extern "C" fn bridge_resumed(cpu: *mut Cpu) -> Action {
    resumed();
    let frame = frame::current();
    if (*(*frame).call).reply.kind != 0 {
        Action::jump(&raw mut (*frame).stop)
    } else {
        Action::value((*cpu).x[0])
    }
}

unsafe fn rebind(fiber: *mut Fiber) {
    let base = frame::base();
    let call = (*base).call;
    let stop_word = (*call).stop;
    (*fiber).call.overrides = (*call).overrides;
    (*fiber).call.override_count = (*call).override_count;
    (*fiber).call.stop = stop_word;
    (*fiber).call.context = (*call).context;
    (*fiber).call.callback = (*call).callback;
    (*fiber).call.ticks = (*call).ticks;
    (*fiber).call.tick_hz = (*call).tick_hz;
    (*fiber).call.pacga = (*call).pacga;
    let root = (*fiber).root;
    if !root.is_null() {
        (*root).caller_fp = (*base).caller_fp;
        (*root).stop_word = stop_word;
        (*root).checkpoint_after_ns = 0;
        (*root).first_override = (*base).first_override;
        (*root).fused = (*base).fused;
        (*root).lease = (*base).lease;
        (*root).recorder = (*base).recorder;
    }
}

unsafe fn transfer(from_cpu: *const Cpu, to: *mut Fiber) -> Action {
    let from = current();
    let base = frame::base();
    let next = if to.is_null() {
        (*(*base).call).cpu
    } else {
        &raw mut (*to).cpu
    };
    (*next).tpidr = (*from_cpu).tpidr;
    (*next).tpidrro = (*from_cpu).tpidrro;
    (*next).fpcr = (*from_cpu).fpcr;
    (*next).fpsr = (*from_cpu).fpsr;
    (*next).excl_addr = u64::MAX;
    (*next).thread = (*from_cpu).thread;
    if !from.is_null() {
        (*from).root = frame::current();
    }
    if !to.is_null() {
        rebind(to);
    }
    let save = if from.is_null() {
        BASE_SP.with(Cell::as_ptr)
    } else {
        &raw mut (*from).saved_sp
    };
    let load = if to.is_null() {
        BASE_SP.get()
    } else {
        (*to).saved_sp
    };
    LEAVING.set(from);
    CURRENT.set(to);
    frame::set_current(if to.is_null() { base } else { (*to).root });
    Action::transfer(save, load)
}

pub unsafe fn switch(c: *mut Cpu, target: *mut Fiber) -> Action {
    let frame = frame::current();
    let error = if frame::base().is_null() || frame.is_null() || !(*frame).previous.is_null() {
        Some("fiber switch from nested guest entry is unsupported")
    } else if !target.is_null()
        && (!ptr::eq((*target).owner, &OWNER) || (*target).running.load(Acquire) == 0)
    {
        Some("fiber switch target is not reserved by this library")
    } else if target.is_null() && current().is_null() {
        Some("SwitchToFiber(NULL) outside a fiber")
    } else {
        None
    };
    if let Some(error) = error {
        if !target.is_null() {
            cg_fiber_release(target);
        }
        let Control::Jump(jump) = fault(format_args!("{error}")) else {
            unreachable!()
        };
        return Action::jump(jump);
    }
    transfer(c, target)
}

pub unsafe fn mark_returned() -> Option<u64> {
    let fiber = current();
    if fiber.is_null() || (*frame::current()).call != &raw mut (*fiber).call {
        None
    } else {
        (*fiber).finished.store(1, Release);
        Some((*fiber).address)
    }
}

#[repr(C)]
struct Start {
    call: *mut Call,
    fused: u32,
    lease: Option<Lease>,
    recorder: *const crate::recorder_service::RecorderService,
}

const _: () = {
    assert!(size_of::<Start>() == 32);
    assert!(offset_of!(Start, fused) == 8);
    assert!(offset_of!(Start, lease) == 16);
    assert!(offset_of!(Start, recorder) == 24);
};

#[unsafe(no_mangle)]
unsafe extern "C" fn bridge_fiber_start(fiber: *mut Fiber, start: *mut Start) {
    resumed();
    let base = frame::base();
    start.write(Start {
        call: &raw mut (*fiber).call,
        fused: (*base).fused.into(),
        lease: (*base).lease,
        recorder: (*base).recorder,
    });
}

#[unsafe(no_mangle)]
unsafe extern "C" fn bridge_fiber_finish(fiber: *mut Fiber) -> Action {
    // Faults and ExitThread are published to the *current* base. No bridge
    // resource survives on the terminal stack, which the next worker releases.
    (*fiber).finished.store(1, Release);
    let base = (*frame::base()).call;
    (*base).reply = (*fiber).call.reply;
    (*(*base).cpu).pc = (*fiber).call.reply.value;
    transfer(&raw const (*fiber).cpu, ptr::null_mut())
}

#[unsafe(no_mangle)]
unsafe extern "C" fn cg_fiber_new(spec: *const Spec, reply: *mut Reply) -> *mut Fiber {
    let spec = &*spec;
    let Some(top) = spec
        .stack
        .checked_add(spec.size)
        .filter(|_| spec.address != 0 && spec.entry != 0 && spec.size >= 16)
    else {
        (*reply).fault(b"invalid guest fiber specification");
        return ptr::null_mut();
    };
    let fiber: *mut Fiber = libc::calloc(1, size_of::<Fiber>()).cast();
    let page = libc::sysconf(libc::_SC_PAGESIZE);
    if fiber.is_null() || page <= 0 {
        libc::free(fiber.cast());
        (*reply).fault(b"cannot allocate native fiber state");
        return ptr::null_mut();
    }
    let mapping_size = HOST_STACK + page as usize;
    let mapping = libc::mmap(
        ptr::null_mut(),
        mapping_size,
        libc::PROT_READ | libc::PROT_WRITE,
        libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE | libc::MAP_STACK,
        -1,
        0,
    );
    if mapping == libc::MAP_FAILED || libc::mprotect(mapping, page as usize, libc::PROT_NONE) != 0 {
        if mapping != libc::MAP_FAILED {
            libc::munmap(mapping, mapping_size);
        }
        libc::free(fiber.cast());
        (*reply).fault(b"cannot reserve guarded native fiber stack");
        return ptr::null_mut();
    }
    let mut cpu = Cpu::new();
    cpu.sp = top & !15;
    cpu.x[0] = spec.argument;
    cpu.excl_addr = u64::MAX;
    let mut call = Call::EMPTY;
    call.cpu = &raw mut (*fiber).cpu;
    call.entry = spec.entry;
    // fx controls, r15/r14/r13/r12/rbx/rbp and return PC as consumed by the
    // stack switch. The final pad gives entry the SysV rsp % 16 == 8.
    let stack = mapping
        .cast::<u8>()
        .add(mapping_size - 80)
        .cast::<[usize; 10]>();
    stack.write([
        0x037f,
        0x1f80,
        0,
        0,
        fiber as usize,
        0,
        0,
        0,
        bridge_stack_entry as *const () as usize,
        0,
    ]);
    fiber.write(Fiber {
        cpu,
        call,
        root: ptr::null_mut(),
        saved_sp: stack.cast(),
        mapping,
        mapping_size,
        address: spec.address,
        owner: &OWNER,
        references: AtomicU32::new(1),
        running: AtomicU32::new(0),
        finished: AtomicU32::new(0),
    });
    fiber
}
