//! Joinable pthreads. The stack is reserved up front and faulted in as the
//! thread touches it. Drop detaches a thread that was neither joined nor detached.

use std::sync::Arc;
use std::sync::atomic::{AtomicI32, AtomicU64, Ordering};

use super::{cpu, priority, stack};
use crate::{CpuMask, Result, os};

/// Linux keeps 15 characters of a thread name.
pub const THREAD_NAME_MAX: usize = 15;

/// A join that timed out. The thread is still running and still owned.
#[derive(Debug)]
pub enum TimedJoin {
    Finished,
    StillRunning(Thread),
}

#[derive(Debug)]
struct Shared {
    pthread: AtomicU64,
    tid: AtomicI32,
}

struct Start {
    shared: Arc<Shared>,
    name: [u8; 16],
    entry: Box<dyn FnOnce() + Send>,
}

/// Joinable thread. Detach or join consumes it.
#[derive(Debug)]
pub struct Thread {
    shared: std::mem::ManuallyDrop<Arc<Shared>>,
}

impl Thread {
    /// Starts `entry` on a new thread. `stack` `None` uses [`crate::STACK_DEFAULT`].
    pub fn start<F>(entry: F, name: Option<&str>, stack: Option<usize>) -> Result<Self>
    where
        F: FnOnce() + Send + 'static,
    {
        let shared = Arc::new(Shared {
            pthread: AtomicU64::new(0),
            tid: AtomicI32::new(0),
        });
        let start = Box::into_raw(Box::new(Start {
            shared: Arc::clone(&shared),
            name: thread_name(name),
            entry: Box::new(entry),
        }));
        match create(start, stack.unwrap_or(crate::STACK_DEFAULT)) {
            Ok(handle) => {
                shared.pthread.store(handle as u64, Ordering::Release);
                Ok(Self {
                    shared: std::mem::ManuallyDrop::new(shared),
                })
            }
            Err(err) => {
                drop(unsafe { Box::from_raw(start) });
                Err(err)
            }
        }
    }

    /// Starts a thread nobody joins.
    pub fn spawn<F>(entry: F, name: Option<&str>, stack: Option<usize>) -> Result<()>
    where
        F: FnOnce() + Send + 'static,
    {
        Self::start(entry, name, stack)?.detach()
    }

    pub fn join(self) -> Result<()> {
        let shared = self.into_shared();
        let rc = unsafe { libc::pthread_join(pthread_of(&shared), std::ptr::null_mut()) };
        if rc != 0 {
            unsafe { libc::pthread_detach(pthread_of(&shared)) };
            return Err(crate::Error::Os(rc));
        }
        Ok(())
    }

    /// Waits at most `timeout_ns`. The deadline is `CLOCK_REALTIME`.
    pub fn join_timeout(self, timeout_ns: u64) -> Result<TimedJoin> {
        let mut now = unsafe { std::mem::zeroed() };
        os::posix(unsafe { libc::clock_gettime(libc::CLOCK_REALTIME, &mut now) })?;
        let end = (now.tv_sec as u64)
            .wrapping_mul(1_000_000_000)
            .wrapping_add(now.tv_nsec as u64)
            .wrapping_add(timeout_ns);
        now.tv_sec = (end / 1_000_000_000) as libc::time_t;
        now.tv_nsec = (end % 1_000_000_000) as libc::c_long;
        let rc = unsafe {
            libc::pthread_timedjoin_np(pthread_of(&self.shared), std::ptr::null_mut(), &now)
        };
        if rc == 0 {
            let _shared = self.into_shared();
            return Ok(TimedJoin::Finished);
        }
        if rc == libc::ETIMEDOUT {
            return Ok(TimedJoin::StillRunning(self));
        }
        let shared = self.into_shared();
        unsafe { libc::pthread_detach(pthread_of(&shared)) };
        Err(crate::Error::Os(rc))
    }

    pub fn detach(self) -> Result<()> {
        let shared = self.into_shared();
        let rc = unsafe { libc::pthread_detach(pthread_of(&shared)) };
        if rc != 0 {
            return Err(crate::Error::Os(rc));
        }
        Ok(())
    }

    /// `None` is the calling thread. Returns the previous mask.
    pub fn set_affinity(thread: Option<&Self>, mask: CpuMask) -> Result<CpuMask> {
        let pthread = match thread {
            Some(thread) => pthread_of(&thread.shared),
            None => unsafe { libc::pthread_self() },
        };
        cpu::set_thread_affinity(pthread, mask)
    }

    pub fn set_priority(&self, level: priority::Priority) -> Result<()> {
        priority::renice(self.shared.tid.load(Ordering::Acquire), level);
        Ok(())
    }

    fn into_shared(mut self) -> Arc<Shared> {
        let shared = unsafe { std::mem::ManuallyDrop::take(&mut self.shared) };
        std::mem::forget(self);
        shared
    }
}

impl Drop for Thread {
    fn drop(&mut self) {
        unsafe {
            libc::pthread_detach(pthread_of(&self.shared));
            std::mem::ManuallyDrop::drop(&mut self.shared);
        }
    }
}

fn create(start: *mut Start, stack: usize) -> Result<libc::pthread_t> {
    let mut attr = unsafe { std::mem::zeroed() };
    let init = unsafe { libc::pthread_attr_init(&mut attr) };
    if init != 0 {
        return Err(crate::Error::Os(init));
    }
    let sized = unsafe { libc::pthread_attr_setstacksize(&mut attr, stack) };
    let mut handle: libc::pthread_t = 0;
    let created = if sized == 0 {
        unsafe { libc::pthread_create(&mut handle, &attr, thread_main, start as *mut libc::c_void) }
    } else {
        sized
    };
    unsafe { libc::pthread_attr_destroy(&mut attr) };
    if created != 0 {
        Err(crate::Error::Os(created))
    } else {
        Ok(handle)
    }
}

fn pthread_of(shared: &Shared) -> libc::pthread_t {
    shared.pthread.load(Ordering::Acquire) as libc::pthread_t
}

fn thread_name(name: Option<&str>) -> [u8; 16] {
    let mut buf = [0u8; 16];
    if let Some(name) = name {
        let take = name.len().min(THREAD_NAME_MAX);
        buf[..take].copy_from_slice(&name.as_bytes()[..take]);
    }
    buf
}

unsafe extern "C" {
    fn pthread_setname_np(thread: libc::pthread_t, name: *const libc::c_char) -> libc::c_int;
}

extern "C" fn thread_main(arg: *mut libc::c_void) -> *mut libc::c_void {
    let Start {
        shared,
        name,
        entry,
    } = *unsafe { Box::from_raw(arg as *mut Start) };
    stack::ensure_alt_stack();
    shared.tid.store(os::gettid() as i32, Ordering::Release);
    if name[0] != 0 {
        unsafe { pthread_setname_np(libc::pthread_self(), name.as_ptr() as *const libc::c_char) };
    }
    entry();
    drop(shared);
    std::ptr::null_mut()
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::*;

    #[test]
    fn join_waits_for_the_entry() {
        static RAN: AtomicBool = AtomicBool::new(false);
        let thread = Thread::start(
            || RAN.store(true, Ordering::Release),
            Some("join-test"),
            None,
        )
        .unwrap();
        thread.join().unwrap();
        assert!(RAN.load(Ordering::Acquire));
    }
}
