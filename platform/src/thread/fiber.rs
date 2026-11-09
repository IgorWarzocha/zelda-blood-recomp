//! Stack switch from `linux.c`. glibc `swapcontext` takes a syscall on every
//! switch, and the game switches often, so this saves only the callee-saved
//! registers, MXCSR, and the x87 control word.

use std::cell::Cell;

use crate::{Result, os};

struct FiberInner {
    /// Written by the thread switching off this fiber and read by the next one.
    /// A fiber runs on one thread at a time; the switch is the handoff.
    sp: *mut u8,
    stack: *mut u8,
    size: usize,
}

thread_local! {
    static OWN: Cell<FiberInner> = const {
        Cell::new(FiberInner {
            sp: std::ptr::null_mut(),
            stack: std::ptr::null_mut(),
            size: 0,
        })
    };
    static CUR: Cell<*mut FiberInner> = const { Cell::new(std::ptr::null_mut()) };
}

/// Execution context with its own stack. A fiber may resume on another thread.
///
/// The entry given to [`Fiber::new`] does not return. Freeing a fiber abandons
/// that entry where it last switched, as `plat_fiber_free` unmaps the stack.
pub struct Fiber {
    inner: *mut FiberInner,
    owned: bool,
}

// The pointer is the fiber's identity. The owner must not run it on two threads.
unsafe impl Send for Fiber {}
unsafe impl Sync for Fiber {}

impl Fiber {
    /// The calling thread's own context, once, before its first switch.
    pub fn current() -> Result<Self> {
        let inner = OWN.with(|own| {
            own.set(FiberInner {
                sp: std::ptr::null_mut(),
                stack: std::ptr::null_mut(),
                size: 0,
            });
            own.as_ptr()
        });
        CUR.with(|cur| cur.set(inner));
        Ok(Self {
            inner,
            owned: false,
        })
    }

    /// The calling thread is on its own context again.
    pub fn unself() -> Result<()> {
        CUR.with(|cur| cur.set(std::ptr::null_mut()));
        Ok(())
    }

    pub fn new<F>(stack: usize, entry: F) -> Result<Self>
    where
        F: FnOnce() + Send + 'static,
    {
        let frame = 10 * std::mem::size_of::<u64>();
        if stack < crate::PAGE_SIZE as usize + frame {
            return Err(crate::Error::Unavailable);
        }
        let memory = map_stack(stack)?;
        let top = (memory as usize + stack) & !15;
        let sp = top - frame;
        if sp < memory as usize + crate::PAGE_SIZE as usize {
            unmap(memory, stack);
            return Err(crate::Error::Unavailable);
        }
        lay_out(sp as *mut u64, entry);
        let inner = Box::into_raw(Box::new(FiberInner {
            sp: sp as *mut u8,
            stack: memory as *mut u8,
            size: stack,
        }));
        Ok(Self { inner, owned: true })
    }

    /// Switches from the fiber the calling thread is running.
    pub fn switch(to: &Self) -> Result<()> {
        let from = CUR.with(|cur| cur.get());
        if from.is_null() {
            return Err(crate::Error::Unavailable);
        }
        CUR.with(|cur| cur.set(to.inner));
        unsafe { plat_fiber_swap(&mut (*from).sp, (*to.inner).sp) };
        Ok(())
    }

    /// Drops a fiber nobody is running.
    pub fn free(self) -> Result<()> {
        Ok(())
    }
}

impl Drop for Fiber {
    fn drop(&mut self) {
        if !self.owned {
            return;
        }
        unsafe {
            let inner = Box::from_raw(self.inner);
            if !inner.stack.is_null() {
                unmap(inner.stack as *mut libc::c_void, inner.size);
            }
        }
    }
}

fn map_stack(stack: usize) -> Result<*mut libc::c_void> {
    let memory = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            stack,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE | libc::MAP_STACK,
            -1,
            0,
        )
    };
    if memory == libc::MAP_FAILED {
        return os::fail();
    }
    if unsafe { libc::mprotect(memory, crate::PAGE_SIZE as usize, libc::PROT_NONE) } != 0 {
        unmap(memory, stack);
        return os::fail();
    }
    Ok(memory)
}

fn unmap(memory: *mut libc::c_void, size: usize) {
    unsafe { libc::munmap(memory, size) };
}

fn lay_out(words: *mut u64, entry: impl FnOnce() + Send + 'static) {
    let boxed: Box<dyn FnOnce() + Send> = Box::new(entry);
    let arg = Box::into_raw(Box::new(boxed));
    unsafe {
        words.write(0x037f);
        words.add(1).write(0x1f80);
        words.add(2).write(0);
        words.add(3).write(0);
        words.add(4).write(arg as u64);
        words.add(5).write(fiber_start as u64);
        words.add(6).write(0);
        words.add(7).write(0);
        words.add(8).write(plat_fiber_entry as u64);
        words.add(9).write(0);
    }
}

extern "C" fn fiber_start(arg: *mut libc::c_void) {
    let entry = unsafe { Box::from_raw(arg as *mut Box<dyn FnOnce() + Send>) };
    entry();
}

unsafe extern "C" {
    fn plat_fiber_swap(save: *mut *mut u8, load: *mut u8);
    fn plat_fiber_entry();
}

mod asm;

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::*;

    #[test]
    fn switch_runs_the_entry_and_returns() {
        static HIT: AtomicBool = AtomicBool::new(false);
        let main = Fiber::current().unwrap();
        let child = Fiber::new(128 * 1024, move || {
            HIT.store(true, Ordering::Release);
            Fiber::switch(&main).unwrap();
        })
        .unwrap();
        Fiber::switch(&child).unwrap();
        assert!(HIT.load(Ordering::Acquire));
        child.free().unwrap();
        Fiber::unself().unwrap();
    }
}
