//! Signal handshake that stops a thread, reads its registers, and lets it go.
//! A thread blocked in the kernel never runs the handler, so stop gives up
//! after [`INTERRUPT_WAIT_NS`].

use std::sync::atomic::{AtomicI32, AtomicU64, Ordering};

use parking_lot::Mutex;

use crate::{Address, Result, os, time};

/// How long [`Interrupt::stop`] waits before giving the thread back.
pub const INTERRUPT_WAIT_NS: u64 = 200_000;

const IDLE: i32 = 0;
const REQ: i32 = 1;
const STOPPED: i32 = 2;
const GO: i32 = 3;

/// Handle a thread makes for itself so another thread can stop it.
#[derive(Debug)]
pub struct Interrupt {
    inner: *mut Intr,
}

/// Instruction and stack pointers captured while a thread is stopped.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StoppedContext {
    pub instruction: Address,
    pub stack: Address,
}

struct Intr {
    thread: libc::pthread_t,
    state: AtomicI32,
    rip: AtomicU64,
    rsp: AtomicU64,
    redirect: AtomicU64,
}

// The handle is sent to the thread that stops this one. The target's signal
// handler is the only other reader, and the state word orders those accesses.
unsafe impl Send for Interrupt {}

impl Interrupt {
    pub fn for_current() -> Result<Self> {
        let signal = install_signal()?;
        if signal == 0 {
            return Err(crate::Error::Unavailable);
        }
        let key = interrupt_key()?;
        let inner = Box::into_raw(Box::new(Intr {
            thread: unsafe { libc::pthread_self() },
            state: AtomicI32::new(IDLE),
            rip: AtomicU64::new(0),
            rsp: AtomicU64::new(0),
            redirect: AtomicU64::new(0),
        }));
        let rc = unsafe { libc::pthread_setspecific(key, inner as *const libc::c_void) };
        if rc != 0 {
            drop(unsafe { Box::from_raw(inner) });
            return Err(crate::Error::Os(rc));
        }
        Ok(Self { inner })
    }

    /// `None` when the thread did not stop in time. It keeps running.
    pub fn stop(&self) -> Result<Option<StoppedContext>> {
        let intr = unsafe { &*self.inner };
        if intr
            .state
            .compare_exchange(IDLE, REQ, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Ok(None);
        }
        let signal = install_signal()?;
        if unsafe { libc::pthread_kill(intr.thread, signal) } != 0 {
            intr.state.store(IDLE, Ordering::Release);
            return Ok(None);
        }
        let end = time::now_ns()?.wrapping_add(INTERRUPT_WAIT_NS);
        loop {
            if intr.state.load(Ordering::Acquire) == STOPPED {
                return Ok(Some(StoppedContext {
                    instruction: Address::from_raw(intr.rip.load(Ordering::Relaxed)),
                    stack: Address::from_raw(intr.rsp.load(Ordering::Relaxed)),
                }));
            }
            if time::now_ns()? < end {
                std::hint::spin_loop();
                continue;
            }
            if intr
                .state
                .compare_exchange(REQ, IDLE, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                return Ok(None);
            }
        }
    }

    /// `redirect` `None` continues where the thread stopped.
    ///
    /// Linux applies the address in the signal handler. This call itself does not fail.
    pub fn resume(&self, redirect: Option<Address>) -> Result<()> {
        let intr = unsafe { &*self.inner };
        intr.redirect
            .store(redirect.map(Address::raw).unwrap_or(0), Ordering::Relaxed);
        intr.state.store(GO, Ordering::Release);
        Ok(())
    }

    /// Drops the handle. The caller is the thread itself as it ends, or another
    /// thread once this one no longer runs.
    pub fn free(self) -> Result<()> {
        Ok(())
    }
}

impl Drop for Interrupt {
    fn drop(&mut self) {
        if let Ok(key) = interrupt_key() {
            unsafe {
                if libc::pthread_getspecific(key) == self.inner as *mut libc::c_void {
                    libc::pthread_setspecific(key, std::ptr::null());
                }
                drop(Box::from_raw(self.inner));
            }
        }
    }
}

extern "C" fn intr_handler(
    _sig: libc::c_int,
    _info: *mut libc::siginfo_t,
    context: *mut libc::c_void,
) {
    let Ok(key) = interrupt_key() else {
        return;
    };
    let raw = unsafe { libc::pthread_getspecific(key) } as *mut Intr;
    if raw.is_null() {
        return;
    }
    let intr = unsafe { &*raw };
    let machine = unsafe { &mut *(context as *mut libc::ucontext_t) };
    let regs = &mut machine.uc_mcontext.gregs;
    intr.rip
        .store(regs[libc::REG_RIP as usize] as u64, Ordering::Relaxed);
    intr.rsp
        .store(regs[libc::REG_RSP as usize] as u64, Ordering::Relaxed);
    if intr
        .state
        .compare_exchange(REQ, STOPPED, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    while intr.state.load(Ordering::Acquire) != GO {
        std::hint::spin_loop();
    }
    let redirect = intr.redirect.load(Ordering::Relaxed);
    if redirect != 0 {
        regs[libc::REG_RIP as usize] = redirect as libc::greg_t;
    }
    intr.state.store(IDLE, Ordering::Release);
}

fn install_signal() -> Result<libc::c_int> {
    static SIGNAL: AtomicI32 = AtomicI32::new(0);
    static INSTALL: Mutex<()> = Mutex::new(());
    let existing = SIGNAL.load(Ordering::Acquire);
    if existing != 0 {
        return Ok(existing);
    }
    let (rc, signal) = {
        let _guard = INSTALL.lock();
        let existing = SIGNAL.load(Ordering::Relaxed);
        if existing != 0 {
            return Ok(existing);
        }
        let signal = unsafe { sigrtmin() } + 4;
        let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
        action.sa_sigaction = intr_handler as *const () as usize;
        action.sa_flags = libc::SA_SIGINFO | libc::SA_RESTART | libc::SA_ONSTACK;
        unsafe { libc::sigemptyset(&mut action.sa_mask) };
        let rc = unsafe { libc::sigaction(signal, &action, std::ptr::null_mut()) };
        if rc == 0 {
            SIGNAL.store(signal, Ordering::Release);
        }
        (rc, signal)
    };
    if rc != 0 {
        return os::fail();
    }
    Ok(signal)
}

unsafe extern "C" {
    fn __libc_current_sigrtmin() -> libc::c_int;
}

unsafe fn sigrtmin() -> libc::c_int {
    unsafe { __libc_current_sigrtmin() }
}

fn interrupt_key() -> Result<libc::pthread_key_t> {
    static ONCE: std::sync::Once = std::sync::Once::new();
    static KEY: AtomicI32 = AtomicI32::new(-1);
    ONCE.call_once(|| {
        let mut key: libc::pthread_key_t = 0;
        if unsafe { libc::pthread_key_create(&mut key, None) } == 0 {
            KEY.store(key as i32, Ordering::Release);
        }
    });
    let key = KEY.load(Ordering::Acquire);
    if key < 0 {
        Err(crate::Error::Unavailable)
    } else {
        Ok(key as libc::pthread_key_t)
    }
}
