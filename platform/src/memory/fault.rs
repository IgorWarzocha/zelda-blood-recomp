//! One write-fault hook and one crash hook per process. The write-fault hook
//! runs first. A fault outside this executable is left to the kernel.

use std::sync::atomic::{AtomicUsize, Ordering};

use crate::{Address, Result, thread};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FaultAccess {
    Read,
    Write,
    Execute,
}

/// A crash in this executable's own code. The hook reports it and must end
/// the process.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Crash {
    pub what: &'static str,
    /// Signal number on Linux.
    pub code: u32,
    pub instruction: Address,
    pub executable_offset: u64,
    /// Data access that faulted, when the crash was an access.
    pub access: Option<(FaultAccess, Address)>,
    /// Empty for a fault, whose instruction is exact.
    pub frames: Vec<Address>,
}

static WRITE_HOOK: AtomicUsize = AtomicUsize::new(0);
static CRASH_HOOK: AtomicUsize = AtomicUsize::new(0);
static INSTALLED: AtomicUsize = AtomicUsize::new(0);

/// `hook` returns `true` when it made the page writable and the write should retry.
pub fn set_write_fault_hook(hook: fn(Address) -> bool) -> Result<()> {
    WRITE_HOOK.store(hook as usize, Ordering::Release);
    install();
    Ok(())
}

pub fn set_crash_hook(hook: fn(&Crash)) -> Result<()> {
    CRASH_HOOK.store(hook as usize, Ordering::Release);
    install();
    Ok(())
}

fn install() {
    if INSTALLED.swap(1, Ordering::AcqRel) != 0 {
        return;
    }
    thread::ensure_alt_stack();
    let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
    action.sa_sigaction = fault_handler as *const () as usize;
    action.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK | libc::SA_NODEFER;
    unsafe {
        libc::sigemptyset(&mut action.sa_mask);
        libc::sigaction(libc::SIGSEGV, &action, std::ptr::null_mut());
        libc::sigaction(libc::SIGBUS, &action, std::ptr::null_mut());
        libc::sigaction(libc::SIGILL, &action, std::ptr::null_mut());
        libc::sigaction(libc::SIGFPE, &action, std::ptr::null_mut());
    }
}

extern "C" fn fault_handler(
    sig: libc::c_int,
    info: *mut libc::siginfo_t,
    context: *mut libc::c_void,
) {
    let machine = unsafe { &*(context as *const libc::ucontext_t) };
    let err = machine.uc_mcontext.gregs[libc::REG_ERR as usize];
    let fault_at = unsafe { (*info).si_addr() } as u64;
    if sig == libc::SIGSEGV && err & 2 != 0 {
        if let Some(hook) = fn_of::<fn(Address) -> bool>(WRITE_HOOK.load(Ordering::Acquire)) {
            if hook(Address::from_raw(fault_at)) {
                return;
            }
        }
    }
    let rip = machine.uc_mcontext.gregs[libc::REG_RIP as usize] as u64;
    let Some(hook) = fn_of::<fn(&Crash)>(CRASH_HOOK.load(Ordering::Acquire)) else {
        restore(sig);
        return;
    };
    let (ours, base) = module_base(rip);
    if !ours {
        restore(sig);
        return;
    }
    let mut crash = Crash {
        what: what(sig),
        code: sig as u32,
        instruction: Address::from_raw(rip),
        executable_offset: rip.wrapping_sub(base),
        access: None,
        frames: Vec::new(),
    };
    if sig == libc::SIGSEGV || sig == libc::SIGBUS {
        let access = if err & 16 != 0 {
            FaultAccess::Execute
        } else if err & 2 != 0 {
            FaultAccess::Write
        } else {
            FaultAccess::Read
        };
        crash.access = Some((access, Address::from_raw(fault_at)));
    }
    hook(&crash);
    restore(sig);
}

fn what(sig: libc::c_int) -> &'static str {
    match sig {
        libc::SIGSEGV => "access violation",
        libc::SIGBUS => "bus error",
        libc::SIGILL => "illegal instruction",
        _ => "arithmetic exception",
    }
}

fn module_base(rip: u64) -> (bool, u64) {
    let mut at: libc::Dl_info = unsafe { std::mem::zeroed() };
    let mut here: libc::Dl_info = unsafe { std::mem::zeroed() };
    let same = unsafe {
        libc::dladdr(rip as *const libc::c_void, &mut at) != 0
            && libc::dladdr(fault_handler as *const libc::c_void, &mut here) != 0
            && at.dli_fbase == here.dli_fbase
    };
    (same, here.dli_fbase as u64)
}

fn restore(sig: libc::c_int) {
    unsafe { libc::signal(sig, libc::SIG_DFL) };
}

/// The stored word is either 0 or a function pointer this process installed.
fn fn_of<T>(raw: usize) -> Option<T> {
    if raw == 0 {
        None
    } else {
        Some(unsafe { std::mem::transmute_copy(&raw) })
    }
}
