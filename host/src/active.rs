//! The boot record dispatch and the rtld callbacks share.
//!
//! [`install`] publishes it for this thread until the guard drops. Callbacks
//! run on that thread. A borrow of [`Rest`] ends before a nested guest call,
//! so a re-entered callback can borrow [`Rest`] again. The registry is borrowed
//! separately from [`Rest`]: a host function may re-enter dispatch while the
//! registry call is still on the stack.

use std::cell::Cell;
use std::sync::{Arc, Mutex, RwLock};

use host_cb::HostRegistry;
use kernel::{Kernel, ThreadId};
use memory::AddressSpace;

use crate::fault::BootFault;
use crate::map::SharedSpace;
use crate::plan::ModuleInit;

thread_local! {
    static ACTIVE: Cell<*mut Boot> = const { Cell::new(std::ptr::null_mut()) };
}

pub(crate) struct Boot {
    pub registry: Arc<HostRegistry>,
    pub rest: Rest,
}

#[derive(Clone)]
pub(crate) struct Rest {
    pub space: SharedSpace,
    pub cpu_guard: Option<memory::CpuGuard>,
    pub kernel: Arc<Mutex<Kernel>>,
    pub thread: ThreadId,
    pub modules: Vec<ModuleInit>,
    pub start: u64,
    pub nnmain: u64,
    pub error: Option<BootFault>,
    pub inits_done: bool,
    pub nnmain_entered: bool,
    pub ipc: Arc<Mutex<ipc::SessionStore>>,
    pub files: Arc<RwLock<fs::FileSystem>>,
    pub media: Arc<Mutex<crate::media_calls::State>>,
    pub network: Arc<crate::network_calls::State>,
    pub system: Arc<Mutex<crate::system_calls::State>>,
    pub graphics: Arc<Mutex<crate::graphics::State>>,
    pub procedures: Arc<crate::graphics::Procedures>,
    pub native_graphics: crate::graphics::native_backend::SharedDevice,
    pub fibers: Arc<Mutex<crate::native_fibers::State>>,
    pub native: Arc<compiled_guest::NativeGuest>,
    pub overrides: Arc<Vec<u64>>,
    pub workers: Arc<crate::native_threads::Workers>,
    pub dispatch_lease: Option<kernel::DispatchLease>,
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

#[inline(always)]
pub(crate) fn with_boot<R>(body: impl FnOnce(&mut Boot) -> R) -> R {
    let boot = current();
    // SAFETY: `install` holds the exclusive `Boot` for this thread until `Guard`
    // drops. `body` must not call `with_boot` or `with_rest`.
    unsafe { body(&mut *boot) }
}

#[inline(always)]
pub(crate) fn with_rest<R>(body: impl FnOnce(&mut Rest) -> R) -> R {
    let boot = current();
    // SAFETY: same exclusive `Boot` as `with_boot`. `body` must return before
    // another `with_rest` or `with_boot` on this thread.
    unsafe { body(&mut (*boot).rest) }
}

/// Give a native worker its own TLS record, sharing only synchronized state.
pub(crate) fn fork(thread: ThreadId) -> Boot {
    with_boot(|boot| {
        let mut rest = boot.rest.clone();
        rest.thread = thread;
        rest.dispatch_lease = None;
        rest.error = None;
        Boot {
            registry: boot.registry.clone(),
            rest,
        }
    })
}

pub(crate) fn with_kernel<R>(
    body: impl FnOnce(&mut Kernel) -> Result<R, BootFault>,
) -> Result<R, BootFault> {
    let (kernel, workers, caller) =
        with_rest(|rest| (rest.kernel.clone(), rest.workers.clone(), rest.thread));
    workers.with_kernel(&kernel, caller, body)
}

pub(crate) fn with_files<R>(
    body: impl FnOnce(&mut fs::FileSystem) -> Result<R, BootFault>,
) -> Result<R, BootFault> {
    let files = with_rest(|rest| rest.files.clone());
    let mut files = files
        .write()
        .map_err(|_| BootFault::Poisoned { what: "filesystem" })?;
    body(&mut files)
}

pub(crate) fn with_files_read<R>(
    body: impl FnOnce(&fs::FileSystem) -> Result<R, BootFault>,
) -> Result<R, BootFault> {
    let files = with_rest(|rest| rest.files.clone());
    let files = files
        .read()
        .map_err(|_| BootFault::Poisoned { what: "filesystem" })?;
    body(&files)
}

/// The lock is never held across a guest call or a kernel operation.
pub(crate) fn with_space<R>(
    body: impl FnOnce(&mut AddressSpace) -> Result<R, memory::Error>,
) -> Result<R, memory::Error> {
    let space = with_rest(|rest| rest.space.clone());
    let mut space = space.lock().map_err(|_| memory::Error::Host {
        what: "guest address-space lock poisoned",
        addr: 0,
        size: 0,
    })?;
    body(&mut space)
}

/// Fast-path guest read bypassing the global `SharedSpace` mutex via
/// `CpuGuard::try_fast_read` when unguarded and covered by a committed region.
#[inline]
pub(crate) fn read_guest(addr: u64, out: &mut [u8]) -> Result<(), memory::Error> {
    if out.is_empty() {
        return Ok(());
    }
    let boot = current();
    // SAFETY: `install` holds the exclusive `Boot` for this thread; reference
    // ends before any fallback `with_space` call.
    if unsafe {
        (*boot)
            .rest
            .cpu_guard
            .as_ref()
            .is_some_and(|guard| guard.try_fast_read(addr, out))
    } {
        return Ok(());
    }
    with_space(|space| space.read(memory::GuestAddr::new(addr), out))
}

/// Fast-path guest write bypassing the global `SharedSpace` mutex and
/// `HostMap::record_write_pages` when unguarded and outside watched ranges.
#[inline]
pub(crate) fn write_guest(addr: u64, data: &[u8]) -> Result<(), memory::Error> {
    if data.is_empty() {
        return Ok(());
    }
    let boot = current();
    // SAFETY: `install` holds the exclusive `Boot` for this thread; reference
    // ends before any fallback `with_space` call.
    if unsafe {
        (*boot)
            .rest
            .cpu_guard
            .as_ref()
            .is_some_and(|guard| guard.try_fast_write(addr, data))
    } {
        return Ok(());
    }
    with_space(|space| space.write(memory::GuestAddr::new(addr), data))
}

/// Fast-path guest little-endian read-modify-write (`width <= 8`) bypassing
/// `SharedSpace` via a single `CpuGuard::try_fast_update_le` RCU lookup.
#[inline]
pub(crate) fn update_guest_le(
    addr: u64,
    width: usize,
    update: impl FnOnce(u64) -> u64,
) -> Result<(), memory::Error> {
    if width == 0 {
        return Ok(());
    }
    let mut update = Some(update);
    let boot = current();
    // SAFETY: `install` holds the exclusive `Boot` for this thread; reference
    // ends before any fallback `with_space` call.
    if unsafe {
        (*boot).rest.cpu_guard.as_ref().is_some_and(|guard| {
            guard.try_fast_update_le(addr, width, |word| update.take().unwrap()(word))
        })
    } {
        return Ok(());
    }
    let update = update.take().unwrap();
    with_space(|space| {
        let address = memory::GuestAddr::new(addr);
        let mut raw = [0u8; 8];
        space.read(address, &mut raw[..width])?;
        let next = update(u64::from_le_bytes(raw)).to_le_bytes();
        space.write(address, &next[..width])
    })
}

/// Raw pointer to the thread's immutable `Owners` allocation, valid for the
/// lifetime of the active `Boot` frame without bouncing `Arc<Owners>` refcounts.
#[inline(always)]
pub(crate) fn native_graphics_ptr() -> *const crate::graphics::native_backend::Owners {
    let boot = current();
    // SAFETY: `install` holds `Boot` for this thread for the entire callback,
    // and `rest.native_graphics` is never replaced or dropped while active.
    // Dereferencing accesses the heap `Owners` allocation, disjoint from `Rest`.
    unsafe { Arc::as_ptr(&(*boot).rest.native_graphics) }
}

/// Lock-free guarded-page check for a single guest range on the active thread.
#[inline(always)]
pub(crate) fn overlaps_guarded_fast(addr: u64, bytes: u64) -> bool {
    if bytes == 0 {
        return false;
    }
    let boot = current();
    // SAFETY: `install` holds `Boot` for this thread; borrow ends immediately.
    unsafe {
        (*boot)
            .rest
            .cpu_guard
            .as_ref()
            .is_some_and(|guard| guard.overlaps_fast(addr, bytes))
    }
}

/// Lock-free guarded-page check for two guest ranges in a single TLS lookup.
#[inline(always)]
pub(crate) fn overlaps_guarded_fast_2(a: (u64, u64), b: (u64, u64)) -> bool {
    if a.1 == 0 && b.1 == 0 {
        return false;
    }
    let boot = current();
    // SAFETY: `install` holds `Boot` for this thread; borrow ends immediately.
    unsafe {
        (*boot).rest.cpu_guard.as_ref().is_some_and(|guard| {
            (a.1 != 0 && guard.overlaps_fast(a.0, a.1))
                || (b.1 != 0 && guard.overlaps_fast(b.0, b.1))
        })
    }
}

#[inline(always)]
fn current() -> *mut Boot {
    ACTIVE.with(|slot| {
        let boot = slot.get();
        assert!(!boot.is_null(), "guest entry is not running on this thread");
        boot
    })
}
