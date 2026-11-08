//! The boot record dispatch and the rtld callbacks share.
//!
//! [`install`] publishes it for this thread until the guard drops. Callbacks
//! run on that thread. A borrow of [`Rest`] ends before a nested guest call,
//! so a re-entered callback can borrow [`Rest`] again. The registry is borrowed
//! separately from [`Rest`]: a host function may re-enter dispatch while the
//! registry call is still on the stack.

use std::cell::Cell;
use std::collections::HashMap;

use host_cb::HostRegistry;
use kernel::{Kernel, ThreadId};
use memory::AddressSpace;

use crate::fault::BootFault;
use crate::plan::ModuleInit;

thread_local! {
    static ACTIVE: Cell<*mut Boot> = const { Cell::new(std::ptr::null_mut()) };
}

pub(crate) struct Boot {
    pub registry: HostRegistry,
    pub rest: Rest,
}

pub(crate) struct Rest {
    pub space: *mut AddressSpace,
    pub kernel: *mut Kernel,
    pub thread: ThreadId,
    pub bodies: HashMap<u64, cpu::GuestFn>,
    pub modules: Vec<ModuleInit>,
    pub start: u64,
    pub nnmain: u64,
    pub error: Option<BootFault>,
    pub inits_done: bool,
    pub nnmain_entered: bool,
}

pub(crate) struct Guard;

impl Drop for Guard {
    fn drop(&mut self) {
        ACTIVE.with(|slot| slot.set(std::ptr::null_mut()));
    }
}

/// Publish `boot` for this thread. Panics if a boot is already published.
pub(crate) fn install(boot: &mut Boot) -> Guard {
    ACTIVE.with(|slot| {
        assert!(
            slot.get().is_null(),
            "guest entry is already running on this thread"
        );
        slot.set(boot);
    });
    Guard
}

pub(crate) fn with_boot<R>(body: impl FnOnce(&mut Boot) -> R) -> R {
    let boot = current();
    // SAFETY: `install` holds the exclusive `Boot` for this thread until `Guard`
    // drops. `body` must not call `with_boot`, `with_rest`, or `registry_ptr`.
    unsafe { body(&mut *boot) }
}

pub(crate) fn with_rest<R>(body: impl FnOnce(&mut Rest) -> R) -> R {
    let boot = current();
    // SAFETY: same exclusive `Boot` as `with_boot`. `body` must return before
    // another `with_rest` or `with_boot` on this thread.
    unsafe { body(&mut (*boot).rest) }
}

pub(crate) fn with_space<R>(body: impl FnOnce(&mut AddressSpace) -> R) -> R {
    let space = with_rest(|rest| rest.space);
    assert!(!space.is_null(), "guest entry has no address space");
    // SAFETY: the pointer is the caller's `AddressSpace`, exclusive for this
    // boot. `with_rest` has already ended.
    unsafe { body(&mut *space) }
}

/// Registry pointer for a host dispatch that must not hold `&mut Boot`.
pub(crate) fn registry_ptr() -> *const HostRegistry {
    let boot = current();
    // SAFETY: the registry field outlives the guard. The caller uses it as a
    // shared reference and does not mutably borrow `Boot` at the same time.
    unsafe { std::ptr::addr_of!((*boot).registry) }
}

fn current() -> *mut Boot {
    ACTIVE.with(|slot| {
        let boot = slot.get();
        assert!(!boot.is_null(), "guest entry is not running on this thread");
        boot
    })
}
