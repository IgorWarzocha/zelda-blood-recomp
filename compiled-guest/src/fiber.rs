use crate::{NativeGuest, RunError, abi, library::symbol};
use std::{ffi::c_void, ptr::NonNull, sync::Arc};

#[repr(C)]
struct Spec {
    address: u64,
    entry: u64,
    argument: u64,
    stack: u64,
    size: u64,
}

type New = unsafe extern "C" fn(*const Spec, *mut abi::Reply) -> *mut c_void;
type Mutate = unsafe extern "C" fn(*mut c_void) -> i32;
type Release = unsafe extern "C" fn(*mut c_void);
type Status = unsafe extern "C" fn(*const c_void) -> u32;
type Current = unsafe extern "C" fn() -> u64;

pub(crate) struct Api {
    new: New,
    finalize: Mutate,
    unref: Release,
    claim: Mutate,
    release: Release,
    status: Status,
    current: Current,
}

impl Api {
    pub(crate) unsafe fn load(handle: *mut c_void) -> Result<Self, RunError> {
        Ok(Self {
            new: unsafe {
                std::mem::transmute::<*mut c_void, New>(symbol(handle, c"cg_fiber_new")?)
            },
            finalize: unsafe {
                std::mem::transmute::<*mut c_void, Mutate>(symbol(handle, c"cg_fiber_finalize")?)
            },
            unref: unsafe {
                std::mem::transmute::<*mut c_void, Release>(symbol(handle, c"cg_fiber_unref")?)
            },
            claim: unsafe {
                std::mem::transmute::<*mut c_void, Mutate>(symbol(handle, c"cg_fiber_claim")?)
            },
            release: unsafe {
                std::mem::transmute::<*mut c_void, Release>(symbol(handle, c"cg_fiber_release")?)
            },
            status: unsafe {
                std::mem::transmute::<*mut c_void, Status>(symbol(handle, c"cg_fiber_status")?)
            },
            current: unsafe {
                std::mem::transmute::<*mut c_void, Current>(symbol(handle, c"cg_fiber_current")?)
            },
        })
    }
}

/// Owns one C-only guest stack and Cpu. A running or reserved stack also holds
/// a native reference, so dropping the catalog owner cannot free it mid-switch.
pub struct NativeFiber {
    pointer: Option<NonNull<c_void>>,
    guest: Arc<NativeGuest>,
    address: u64,
}

// Shared operations touch only C atomics. Mutation/finalize needs exclusive access.
unsafe impl Send for NativeFiber {}
unsafe impl Sync for NativeFiber {}

/// A move-only reservation. Dropping it cancels an unconsumed switch.
#[derive(Debug)]
pub enum FiberTarget {
    Thread,
    Fiber(Reservation),
}

pub struct Reservation {
    pointer: Option<NonNull<c_void>>,
    guest: Arc<NativeGuest>,
}

unsafe impl Send for Reservation {}

impl std::fmt::Debug for Reservation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FiberReservation").finish_non_exhaustive()
    }
}

impl FiberTarget {
    pub(crate) fn into_raw(self) -> *mut c_void {
        match self {
            Self::Thread => std::ptr::null_mut(),
            Self::Fiber(mut claim) => claim
                .pointer
                .take()
                .expect("unconsumed fiber claim")
                .as_ptr(),
        }
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        if let Some(pointer) = self.pointer {
            unsafe { (self.guest.fibers.release)(pointer.as_ptr()) };
        }
    }
}

impl NativeGuest {
    /// # Safety
    /// The guest stack and entry must be valid under the same mapping lifetime
    /// contract as enter(). The fiber must only be scheduled in this process
    /// and library. No Rust frames are placed on the new native stack.
    pub unsafe fn create_fiber(
        self: &Arc<Self>,
        address: u64,
        entry: u64,
        argument: u64,
        stack: u64,
        size: u64,
    ) -> Result<NativeFiber, RunError> {
        let spec = Spec {
            address,
            entry,
            argument,
            stack,
            size,
        };
        let mut reply = abi::Reply::default();
        let pointer = unsafe { (self.fibers.new)(&spec, &mut reply) };
        let pointer = NonNull::new(pointer).ok_or_else(|| {
            let end = reply.message.iter().position(|&b| b == 0).unwrap_or(256);
            RunError::Load(String::from_utf8_lossy(&reply.message[..end]).into_owned())
        })?;
        Ok(NativeFiber {
            pointer: Some(pointer),
            guest: self.clone(),
            address,
        })
    }

    /// Guest FiberType address on this native thread, or zero on its base.
    pub fn current_fiber(&self) -> u64 {
        unsafe { (self.fibers.current)() }
    }
}

impl NativeFiber {
    pub fn is_running(&self) -> bool {
        self.pointer
            .is_some_and(|pointer| unsafe { (self.guest.fibers.status)(pointer.as_ptr()) & 1 != 0 })
    }

    pub fn is_finished(&self) -> bool {
        self.pointer
            .is_none_or(|pointer| unsafe { (self.guest.fibers.status)(pointer.as_ptr()) & 2 != 0 })
    }

    /// Claim before releasing the catalog lock. A reservation counts as running
    /// for finalize and reinitialisation until C consumes it or it is dropped.
    pub fn target(&self) -> Result<FiberTarget, RunError> {
        let pointer = self
            .pointer
            .ok_or_else(|| self.error("fiber is finalized"))?;
        match unsafe { (self.guest.fibers.claim)(pointer.as_ptr()) } {
            0 => Ok(FiberTarget::Fiber(Reservation {
                pointer: Some(pointer),
                guest: self.guest.clone(),
            })),
            1 => Err(self.error("fiber is running or reserved")),
            _ => Err(self.error("fiber has finished")),
        }
    }

    pub fn finalize(&mut self) -> Result<(), RunError> {
        let pointer = self
            .pointer
            .ok_or_else(|| self.error("fiber is already finalized"))?;
        if unsafe { (self.guest.fibers.finalize)(pointer.as_ptr()) } != 0 {
            return Err(self.error("cannot finalize a running or reserved fiber"));
        }
        self.pointer = None;
        Ok(())
    }

    fn error(&self, detail: &str) -> RunError {
        RunError::Fault {
            pc: self.address,
            detail: detail.into(),
        }
    }
}

impl Drop for NativeFiber {
    fn drop(&mut self) {
        if let Some(pointer) = self.pointer.take() {
            unsafe { (self.guest.fibers.unref)(pointer.as_ptr()) };
        }
    }
}

const _: () = assert!(size_of::<Spec>() == 40);
