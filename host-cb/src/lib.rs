//! Host callback surface.
//!
//! Owns registration of host functions at synthetic guest addresses, the
//! override and observer tables, and the calls between host and guest
//! (`rt_call`, `rt_original`). Dispatch of a host address uses the host-call
//! hash table from `runtime/dispatch.c` ([`table`]). The flat module table
//! stays with guest dispatch. The loader owns linked modules; this crate does
//! not map them. Linker sections are not available here: the caller installs
//! the `HOST_OVERRIDE` and `HOST_OBSERVER` tables.
//!
//! Numbers follow `runtime/host.h`, `runtime/hostfn.c`, and `runtime/dispatch.c`
//! (LAS Recomp, MIT, Copyright (c) 2026 Peiikai).
//!
//! `hostfn_register` identifies a binding by name and function address, as the
//! C registry compares `GuestFn` pointers.

#![forbid(unsafe_code)]
#![allow(unknown_lints, unpredictable_function_pointer_comparisons)]

mod table;

use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use cpu::{Cpu, GuestFn};

pub use table::{host_hash, HostCallTarget, HOST_CALL_CAP, HOST_CALL_LIMIT};

/// Guest address. In this runtime it equals the host address.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct GuestAddr(u64);

impl GuestAddr {
    /// `x30` sentinel inside the host-function window (`RT_RET_HOST`).
    /// A guest jump here is fatal. It is not a registered slot.
    pub const RETURN_TO_HOST: Self = Self(0x7020_0ff000);

    pub const fn new(addr: u64) -> Self {
        Self(addr)
    }

    pub const fn get(self) -> u64 {
        self.0
    }

    pub const fn is_return_sentinel(self) -> bool {
        self.0 == Self::RETURN_TO_HOST.0
    }
}

/// Name `hostfn_name` returns for [`GuestAddr::RETURN_TO_HOST`].
pub const RETURN_TO_HOST_NAME: &str = "<return to host>";

/// Start of the synthetic host-function window (`RT_HOSTFN_BASE`).
pub const HOSTFN_BASE: GuestAddr = GuestAddr::new(0x70_2000_0000);

/// Byte length of that window (`RT_HOSTFN_SIZE`). Guest code cannot read it.
pub const HOSTFN_SIZE: u64 = 0x10_0000;

/// Bytes between synthetic slot addresses. Slot `i` is `HOSTFN_BASE + 16 * i`.
pub const HOSTFN_STRIDE: u64 = 16;

/// `hostfn.c` `MAX_HOSTFN`. `dispatch.c` holds half of its host-function cap.
pub const MAX_HOST_FNS: usize = 4096;

/// Overrides added outside the linker table (`MAX_ADDED`).
pub const MAX_ADDED_OVERRIDES: usize = 64;

/// `rt_call` takes at most eight arguments, each a `u64` in `x0`..`x7`.
pub const MAX_CALL_ARGS: usize = 8;

const _: () = {
    let last = HOSTFN_BASE.get() + HOSTFN_STRIDE * (MAX_HOST_FNS as u64 - 1);
    assert!(last < GuestAddr::RETURN_TO_HOST.get());
    assert!(GuestAddr::RETURN_TO_HOST.get() < HOSTFN_BASE.get() + HOSTFN_SIZE);
    assert!(MAX_CALL_ARGS == 8);
    assert!(MAX_HOST_FNS == HOST_CALL_LIMIT);
};

/// Synthetic address of one registered host function.
///
/// Aligned to [`HOSTFN_STRIDE`], at or above [`HOSTFN_BASE`], and strictly
/// below [`GuestAddr::RETURN_TO_HOST`]. Index is below [`MAX_HOST_FNS`].
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct HostFnAddr(GuestAddr);

impl HostFnAddr {
    pub const fn from_index(index: u32) -> Result<Self, Error> {
        if index as usize >= MAX_HOST_FNS {
            return Err(Error::TooManyHostFns);
        }
        let raw = HOSTFN_BASE.get() + HOSTFN_STRIDE * index as u64;
        if raw >= GuestAddr::RETURN_TO_HOST.get() {
            return Err(Error::WindowFull);
        }
        Ok(Self(GuestAddr::new(raw)))
    }

    pub const fn try_from_guest(addr: GuestAddr) -> Result<Self, Error> {
        let raw = addr.get();
        let base = HOSTFN_BASE.get();
        if raw < base || raw >= GuestAddr::RETURN_TO_HOST.get() || (raw - base) % HOSTFN_STRIDE != 0
        {
            return Err(Error::MalformedAddress);
        }
        let index = (raw - base) / HOSTFN_STRIDE;
        if index >= MAX_HOST_FNS as u64 {
            return Err(Error::TooManyHostFns);
        }
        Ok(Self(addr))
    }

    pub const fn get(self) -> GuestAddr {
        self.0
    }

    pub const fn index(self) -> u32 {
        ((self.0.get() - HOSTFN_BASE.get()) / HOSTFN_STRIDE) as u32
    }
}

/// Arguments for one host-to-guest call. Length is at most [`MAX_CALL_ARGS`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CallArgs {
    values: [u64; MAX_CALL_ARGS],
    len: u8,
}

impl CallArgs {
    pub fn new(args: &[u64]) -> Result<Self, Error> {
        if args.len() > MAX_CALL_ARGS {
            return Err(Error::BadArgumentCount);
        }
        let mut values = [0; MAX_CALL_ARGS];
        values[..args.len()].copy_from_slice(args);
        Ok(Self {
            values,
            len: args.len() as u8,
        })
    }

    pub const fn len(self) -> usize {
        self.len as usize
    }

    pub const fn is_empty(self) -> bool {
        self.len == 0
    }

    pub fn as_slice(&self) -> &[u64] {
        &self.values[..self.len as usize]
    }
}

/// Itanium prefix of `nn::fs`. Those imports block, so the slot is marked blocking.
/// The kernel owns giving up the virtual core; this crate only records the class.
pub const FS_BLOCKING_PREFIX: &str = "_ZN2nn2fs";

pub fn blocks_virtual_core(symbol: &str) -> bool {
    symbol.starts_with(FS_BLOCKING_PREFIX)
}

/// One linker-table record (`RtHostEntry`): symbol plus [`GuestFn`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HostEntry {
    pub name: &'static str,
    pub function: GuestFn,
}

/// Which linked table `hostfn_table_size` / `hostfn_table_name` walk.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum HostTable {
    /// `HOST_OVERRIDE`. Replaces the symbol in every module relocation.
    Overrides,
    /// `HOST_OBSERVER`. Jump-slot only. The function calls `rt_original`.
    Observers,
}

/// One registered host function.
///
/// `calls` is the counter `hostfn_entry` increments. `original` is the guest
/// definition an observer wraps.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HostSlot {
    name: &'static str,
    function: GuestFn,
    original: Option<GuestAddr>,
    calls: u64,
    blocking: bool,
}

impl HostSlot {
    pub fn new(name: &'static str, function: GuestFn, original: Option<GuestAddr>) -> Self {
        Self {
            name,
            function,
            original,
            calls: 0,
            blocking: blocks_virtual_core(name),
        }
    }

    pub const fn name(self) -> &'static str {
        self.name
    }

    pub const fn function(self) -> GuestFn {
        self.function
    }

    pub const fn original(self) -> Option<GuestAddr> {
        self.original
    }

    pub const fn calls(self) -> u64 {
        self.calls
    }

    pub const fn is_blocking(self) -> bool {
        self.blocking
    }
}

/// One row of `hostfn_report`: a slot whose call count is not zero.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CallCount {
    pub name: &'static str,
    pub calls: u64,
}

/// Registry lifetime. The C tables are fixed before guest threads start.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum RegistryPhase {
    /// `hostfn_register` and `hostfn_add_override` are still allowed.
    Open,
    /// `hostfn_seal` has run. Registration is closed. Lookups take no lock
    /// beyond the registry mutex that keeps the slot list stable.
    Sealed,
}

/// Why a host-callback operation did not finish.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    /// `hostfn_register` after `hostfn_seal`, or `rt_register_host` after the
    /// host-call table is ready.
    AlreadySealed,
    /// More than [`MAX_HOST_FNS`] registrations.
    TooManyHostFns,
    /// The next slot would land on or past [`GuestAddr::RETURN_TO_HOST`].
    WindowFull,
    /// `hostfn_add_override` after the loader has run.
    OverrideAfterLoad,
    /// More than [`MAX_ADDED_OVERRIDES`] probe overrides.
    TooManyAddedOverrides,
    /// `rt_call` with more than [`MAX_CALL_ARGS`] arguments.
    BadArgumentCount,
    /// `rt_original` outside an observer that has a guest definition.
    NotAnObserver { pc: u64 },
    /// Dispatch saw an address with no host-call table entry.
    UnregisteredEntry { pc: u64 },
    /// Address is not a stride-aligned slot below the return sentinel.
    MalformedAddress,
    /// `rt_dispatch` before [`HostRegistry::seal`].
    NotSealed,
    /// `rt_register_host` of an address that is already in the table.
    DuplicateHost,
    /// `rt_register_host` of a null or misaligned address.
    BadHostEntry,
    /// The host-call table already holds [`HOST_CALL_LIMIT`] entries.
    HostTableFull,
    /// Guest code branched to [`GuestAddr::RETURN_TO_HOST`].
    ReturnSentinel { x0: u64 },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::AlreadySealed => write!(f, "hostfn_register after hostfn_seal"),
            Error::TooManyHostFns => {
                write!(
                    f,
                    "hostfn_register: more than {MAX_HOST_FNS} host functions"
                )
            }
            Error::WindowFull => write!(f, "hostfn_register: host-function window full"),
            Error::OverrideAfterLoad => write!(f, "hostfn_add_override after ldr_load"),
            Error::TooManyAddedOverrides => {
                write!(f, "hostfn_add_override: more than {MAX_ADDED_OVERRIDES}")
            }
            Error::BadArgumentCount => write!(f, "rt_call: more than {MAX_CALL_ARGS} arguments"),
            Error::NotAnObserver { pc } => write!(
                f,
                "rt_original at {pc:#x}: not inside an observer with a guest definition"
            ),
            Error::UnregisteredEntry { pc } => {
                write!(f, "no host function registered at {pc:#x}")
            }
            Error::MalformedAddress => {
                write!(f, "address is not a synthetic host-function slot")
            }
            Error::NotSealed => write!(f, "rt_dispatch before the host-call table is sealed"),
            Error::DuplicateHost => write!(f, "rt_register_host: address registered twice"),
            Error::BadHostEntry => write!(f, "rt_register_host: bad entry"),
            Error::HostTableFull => {
                write!(
                    f,
                    "rt_register_host: more than {HOST_CALL_LIMIT} host functions"
                )
            }
            Error::ReturnSentinel { x0 } => write!(
                f,
                "guest code jumped to the host return address {:#x} (x0 {x0:#x})",
                GuestAddr::RETURN_TO_HOST.get()
            ),
        }
    }
}

impl std::error::Error for Error {}

struct Slot {
    name: &'static str,
    function: GuestFn,
    original: u64,
    calls: AtomicU64,
    blocking: bool,
}

struct Inner {
    phase: RegistryPhase,
    slots: Vec<Slot>,
    added: Vec<HostEntry>,
    overrides: Vec<HostEntry>,
    observers: Vec<HostEntry>,
    loaded: bool,
    table: table::HostCallTable,
}

/// Host-function registry.
///
/// The C runtime keeps this state in the process and seals it before guest
/// threads start. Methods take a shared reference so a host function can
/// re-enter [`Self::call_original`] or [`Self::calls`]. The mutex is not held
/// across the host or guest function.
pub struct HostRegistry {
    inner: Mutex<Inner>,
}

impl fmt::Debug for HostRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let inner = self.lock();
        f.debug_struct("HostRegistry")
            .field("phase", &inner.phase)
            .field("slots", &inner.slots.len())
            .field("added_overrides", &inner.added.len())
            .finish()
    }
}

impl HostRegistry {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(Inner {
                phase: RegistryPhase::Open,
                slots: Vec::new(),
                added: Vec::new(),
                overrides: Vec::new(),
                observers: Vec::new(),
                loaded: false,
                table: table::HostCallTable::new(),
            }),
        }
    }

    pub fn phase(&self) -> RegistryPhase {
        self.lock().phase
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    /// `hostfn_register`. The same `(name, function)` pair returns the same
    /// address. Allowed only while [`RegistryPhase::Open`].
    pub fn register(&self, name: &'static str, function: GuestFn) -> Result<HostFnAddr, Error> {
        self.bind(name, function, None)
    }

    /// `hostfn_register_observer`. Records the guest definition `rt_original`
    /// calls, including when the binding was already registered.
    pub fn register_observer(
        &self,
        name: &'static str,
        function: GuestFn,
        original: GuestAddr,
    ) -> Result<HostFnAddr, Error> {
        self.bind(name, function, Some(original))
    }

    fn bind(
        &self,
        name: &'static str,
        function: GuestFn,
        original: Option<GuestAddr>,
    ) -> Result<HostFnAddr, Error> {
        let mut inner = self.lock();
        if inner.phase != RegistryPhase::Open {
            return Err(Error::AlreadySealed);
        }
        if let Some(index) = find_binding(&inner.slots, name, function) {
            if let Some(original) = original {
                inner.slots[index].original = original.get();
            }
            return HostFnAddr::from_index(index as u32);
        }
        if inner.slots.len() == MAX_HOST_FNS {
            return Err(Error::TooManyHostFns);
        }
        let addr = HostFnAddr::from_index(inner.slots.len() as u32)?;
        let slot = Slot {
            name,
            function,
            original: original.map(GuestAddr::get).unwrap_or(0),
            calls: AtomicU64::new(0),
            blocking: blocks_virtual_core(name),
        };
        inner.slots.push(slot);
        if let Err(error) = inner
            .table
            .register(addr.get().get(), HostCallTarget::Entry)
        {
            inner.slots.pop();
            return Err(error);
        }
        Ok(addr)
    }

    /// `rt_register_host`. A function at a guest address that is not a counted
    /// host-function slot. Refused after [`Self::seal`].
    pub fn register_host(&self, addr: GuestAddr, function: GuestFn) -> Result<(), Error> {
        let mut inner = self.lock();
        if inner.phase != RegistryPhase::Open {
            return Err(Error::AlreadySealed);
        }
        inner
            .table
            .register(addr.get(), HostCallTarget::Direct(function))
    }

    /// `hostfn_add_override`. A probe override outside the linker table, before load.
    pub fn add_override(&self, name: &'static str, function: GuestFn) -> Result<(), Error> {
        let mut inner = self.lock();
        if inner.loaded {
            return Err(Error::OverrideAfterLoad);
        }
        if inner.added.len() == MAX_ADDED_OVERRIDES {
            return Err(Error::TooManyAddedOverrides);
        }
        inner.added.push(HostEntry { name, function });
        Ok(())
    }

    /// The loader has run (`ldr_count() != 0`). Further probe overrides fail.
    pub fn mark_modules_loaded(&self) {
        self.lock().loaded = true;
    }

    /// Replace one linked table. `hostfn_table_size` walks this, not probe overrides.
    /// Refused after [`Self::seal`].
    pub fn install_table(&self, table: HostTable, entries: &[HostEntry]) -> Result<(), Error> {
        let mut inner = self.lock();
        if inner.phase != RegistryPhase::Open {
            return Err(Error::AlreadySealed);
        }
        let dest = match table {
            HostTable::Overrides => &mut inner.overrides,
            HostTable::Observers => &mut inner.observers,
        };
        dest.clear();
        dest.extend_from_slice(entries);
        Ok(())
    }

    /// `hostfn_override`. Added probe overrides win, then the linked table.
    /// `None` when no override is bound.
    pub fn override_fn(&self, name: &str) -> Option<GuestFn> {
        let inner = self.lock();
        find_fn(&inner.added, name).or_else(|| find_fn(&inner.overrides, name))
    }

    /// `hostfn_observer`. `None` when no observer is bound.
    pub fn observer_fn(&self, name: &str) -> Option<GuestFn> {
        let inner = self.lock();
        find_fn(&inner.observers, name)
    }

    /// `hostfn_name`. [`GuestAddr::RETURN_TO_HOST`] is [`RETURN_TO_HOST_NAME`].
    /// Any other address that is not a live slot is `None`.
    pub fn name_at(&self, addr: GuestAddr) -> Option<&'static str> {
        if addr.is_return_sentinel() {
            return Some(RETURN_TO_HOST_NAME);
        }
        let index = slot_index(addr.get())?;
        self.lock().slots.get(index).map(|slot| slot.name)
    }

    /// Snapshot of one registered slot, including its call count.
    pub fn slot(&self, addr: HostFnAddr) -> Option<HostSlot> {
        let inner = self.lock();
        let slot = inner.slots.get(addr.index() as usize)?;
        Some(HostSlot {
            name: slot.name,
            function: slot.function,
            original: nonzero_addr(slot.original),
            calls: slot.calls.load(Ordering::Relaxed),
            blocking: slot.blocking,
        })
    }

    /// `hostfn_seal`. Idempotent. Registers the return sentinel in the
    /// host-call table. The sentinel occupies one table entry, so a registry
    /// that has already filled [`HOST_CALL_LIMIT`] entries cannot seal.
    ///
    /// Does not build the flat module table.
    pub fn seal(&self) -> Result<(), Error> {
        let mut inner = self.lock();
        if inner.phase == RegistryPhase::Sealed {
            return Ok(());
        }
        inner.table.register(
            GuestAddr::RETURN_TO_HOST.get(),
            HostCallTarget::ReturnSentinel,
        )?;
        inner.table.mark_ready();
        inner.phase = RegistryPhase::Sealed;
        Ok(())
    }

    /// `rt_dispatch_lookup` for a host address. `None` before seal, and `None`
    /// when the probe hits an empty slot. A registered slot is
    /// [`HostCallTarget::Entry`], not the slot's own function.
    pub fn lookup(&self, addr: GuestAddr) -> Option<HostCallTarget> {
        let inner = self.lock();
        if inner.phase != RegistryPhase::Sealed {
            return None;
        }
        inner.table.lookup(addr.get())
    }

    /// Dispatch `cpu.pc` through the host-call table.
    ///
    /// A [`HostCallTarget::Entry`] increments that slot's call count and runs
    /// its function. A blocking `nn::fs` slot is still invoked: the kernel
    /// owns giving up the virtual core, and it owns the host-depth word in the
    /// thread prefix. `RT_TRACE_HOSTCALL` stays with the log. `rt_fpcr_sync`
    /// stays with the guest CPU.
    pub fn dispatch(&self, cpu: &mut Cpu) -> Result<(), Error> {
        let target = {
            let inner = self.lock();
            if inner.phase != RegistryPhase::Sealed {
                return Err(Error::NotSealed);
            }
            inner
                .table
                .lookup(cpu.pc)
                .ok_or(Error::UnregisteredEntry { pc: cpu.pc })?
        };
        self.invoke(cpu, target)
    }

    fn invoke(&self, cpu: &mut Cpu, target: HostCallTarget) -> Result<(), Error> {
        match target {
            HostCallTarget::Entry => self.enter(cpu),
            HostCallTarget::ReturnSentinel => Err(Error::ReturnSentinel { x0: cpu.x[0] }),
            HostCallTarget::Direct(function) => {
                function(cpu);
                Ok(())
            }
        }
    }

    fn enter(&self, cpu: &mut Cpu) -> Result<(), Error> {
        let function = {
            let inner = self.lock();
            let index = slot_index(cpu.pc).ok_or(Error::UnregisteredEntry { pc: cpu.pc })?;
            let slot = inner
                .slots
                .get(index)
                .ok_or(Error::UnregisteredEntry { pc: cpu.pc })?;
            slot.calls.fetch_add(1, Ordering::Relaxed);
            slot.function
        };
        function(cpu);
        Ok(())
    }

    /// `hostfn_calls`. Total calls across slots.
    pub fn calls(&self) -> u64 {
        self.lock().slots.iter().fold(0, |total, slot| {
            total.wrapping_add(slot.calls.load(Ordering::Relaxed))
        })
    }

    /// `hostfn_report`. Slots with a non-zero count, busiest first.
    /// Equal counts keep registration order.
    pub fn report(&self) -> Vec<CallCount> {
        let inner = self.lock();
        let mut rows = Vec::new();
        for (index, slot) in inner.slots.iter().enumerate() {
            let calls = slot.calls.load(Ordering::Relaxed);
            if calls != 0 {
                rows.push((calls, index, slot.name));
            }
        }
        rows.sort_by(|left, right| right.0.cmp(&left.0).then(left.1.cmp(&right.1)));
        rows.into_iter()
            .map(|(calls, _, name)| CallCount { name, calls })
            .collect()
    }

    /// `hostfn_table_size`. Linked entries in `table`, not probe overrides.
    pub fn table_size(&self, table: HostTable) -> usize {
        let inner = self.lock();
        linked(&inner, table).len()
    }

    /// `hostfn_table_name`. `None` past the end of `table`.
    pub fn table_name(&self, table: HostTable, index: usize) -> Option<&'static str> {
        let inner = self.lock();
        linked(&inner, table).get(index).map(|entry| entry.name)
    }

    /// `rt_call`. Writes `args` into `x0`..`x7`, sets `x30` to the return
    /// sentinel, dispatches, restores `x30` and `pc`, and returns `x0`.
    /// Does not touch `sp`. Seals on first use. Does not sync the host MXCSR.
    pub fn call_guest(
        &self,
        cpu: &mut Cpu,
        target: GuestAddr,
        args: CallArgs,
    ) -> Result<u64, Error> {
        self.seal()?;
        let saved_lr = cpu.x[30];
        let saved_pc = cpu.pc;
        for (index, value) in args.as_slice().iter().enumerate() {
            cpu.x[index] = *value;
        }
        cpu.x[30] = GuestAddr::RETURN_TO_HOST.get();
        cpu.pc = target.get();
        let dispatched = self.dispatch(cpu);
        cpu.x[30] = saved_lr;
        cpu.pc = saved_pc;
        dispatched?;
        Ok(cpu.x[0])
    }

    /// `rt_original`. From an observer, dispatches that slot's guest definition
    /// with the current `x0`..`x7` and returns `x0`. Uses `cpu.pc`. The
    /// definition must itself be in the host-call table; module code is not.
    pub fn call_original(&self, cpu: &mut Cpu) -> Result<u64, Error> {
        let original = {
            let inner = self.lock();
            let pc = cpu.pc;
            let index = slot_index(pc).ok_or(Error::NotAnObserver { pc })?;
            let slot = inner.slots.get(index).ok_or(Error::NotAnObserver { pc })?;
            if slot.original == 0 {
                return Err(Error::NotAnObserver { pc });
            }
            slot.original
        };
        let saved_lr = cpu.x[30];
        let saved_pc = cpu.pc;
        cpu.x[30] = GuestAddr::RETURN_TO_HOST.get();
        cpu.pc = original;
        let dispatched = self.dispatch(cpu);
        cpu.x[30] = saved_lr;
        cpu.pc = saved_pc;
        dispatched?;
        Ok(cpu.x[0])
    }
}

fn find_binding(slots: &[Slot], name: &str, function: GuestFn) -> Option<usize> {
    slots
        .iter()
        .position(|slot| slot.name == name && slot.function == function)
}

fn find_fn(entries: &[HostEntry], name: &str) -> Option<GuestFn> {
    entries
        .iter()
        .find(|entry| entry.name == name)
        .map(|entry| entry.function)
}

fn linked(inner: &Inner, table: HostTable) -> &[HostEntry] {
    match table {
        HostTable::Overrides => &inner.overrides,
        HostTable::Observers => &inner.observers,
    }
}

fn slot_index(pc: u64) -> Option<usize> {
    let addr = HostFnAddr::try_from_guest(GuestAddr::new(pc)).ok()?;
    Some(addr.index() as usize)
}

fn nonzero_addr(addr: u64) -> Option<GuestAddr> {
    if addr == 0 {
        None
    } else {
        Some(GuestAddr::new(addr))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU64;
    use std::sync::OnceLock;

    extern "C" fn nop(_: *mut Cpu) {}
    extern "C" fn other(_: *mut Cpu) {}

    fn assert_send_sync<T: Send + Sync>() {}

    fn fresh_cpu() -> Cpu {
        Cpu {
            x: [0; 32],
            sp: 0,
            pc: 0,
            nzcv: 0,
            tpidr: 0,
            tpidrro: 0,
            excl_addr: 0,
            excl_val: 0,
            thread: std::ptr::null_mut(),
            fpcr: 0,
            fpsr: 0,
            excl_val_hi: 0,
            guest_jumps: std::ptr::null_mut(),
            _pad: [0; 160],
            v: [0; 32],
        }
    }

    #[test]
    fn slot_zero_is_the_window_base() {
        let addr = HostFnAddr::from_index(0).unwrap();
        assert_eq!(addr.get(), HOSTFN_BASE);
        assert_eq!(addr.index(), 0);
    }

    #[test]
    fn last_slot_stays_below_the_return_sentinel() {
        let addr = HostFnAddr::from_index((MAX_HOST_FNS - 1) as u32).unwrap();
        assert!(addr.get().get() < GuestAddr::RETURN_TO_HOST.get());
        assert_eq!(HostFnAddr::try_from_guest(addr.get()).unwrap(), addr);
    }

    #[test]
    fn past_the_cap_is_not_a_slot() {
        assert_eq!(
            HostFnAddr::from_index(MAX_HOST_FNS as u32),
            Err(Error::TooManyHostFns)
        );
    }

    #[test]
    fn the_return_sentinel_is_not_a_host_function() {
        assert!(GuestAddr::RETURN_TO_HOST.is_return_sentinel());
        assert_eq!(
            HostFnAddr::try_from_guest(GuestAddr::RETURN_TO_HOST),
            Err(Error::MalformedAddress)
        );
    }

    #[test]
    fn a_misaligned_window_address_is_rejected() {
        let raw = GuestAddr::new(HOSTFN_BASE.get() + 1);
        assert_eq!(
            HostFnAddr::try_from_guest(raw),
            Err(Error::MalformedAddress)
        );
    }

    #[test]
    fn nine_call_arguments_are_rejected() {
        assert_eq!(CallArgs::new(&[0; 9]), Err(Error::BadArgumentCount));
        let args = CallArgs::new(&[7, 8]).unwrap();
        assert_eq!(args.len(), 2);
        assert_eq!(args.as_slice(), &[7, 8]);
    }

    #[test]
    fn nn_fs_symbols_block_the_virtual_core() {
        assert!(blocks_virtual_core("_ZN2nn2fs9CloseFileE"));
        assert!(!blocks_virtual_core("_ZN2nn3hidE"));
        let slot = HostSlot::new("_ZN2nn2fs9CloseFileE", nop, None);
        assert!(slot.is_blocking());
        assert_eq!(slot.calls(), 0);
        assert!(!HostSlot::new("_ZN2nn3hidE", nop, None).is_blocking());
    }

    #[test]
    fn register_assigns_stride_addresses_and_dedups_the_same_binding() {
        assert_send_sync::<HostRegistry>();
        let registry = HostRegistry::new();
        assert_eq!(registry.phase(), RegistryPhase::Open);
        let first = registry.register("sym", nop).unwrap();
        let again = registry.register("sym", nop).unwrap();
        let second = registry.register("sym", other).unwrap();
        let renamed = registry.register("other-name", nop).unwrap();
        assert_eq!(first, again);
        assert_eq!(first.get(), HOSTFN_BASE);
        assert_eq!(second.index(), 1);
        assert_eq!(renamed.index(), 2);
        assert_eq!(second.get().get(), HOSTFN_BASE.get() + HOSTFN_STRIDE);
        assert_eq!(registry.phase(), RegistryPhase::Open);
        assert_eq!(registry.lookup(first.get()), None);
        assert_eq!(registry.name_at(first.get()), Some("sym"));
        assert_eq!(
            registry.name_at(GuestAddr::RETURN_TO_HOST),
            Some(RETURN_TO_HOST_NAME)
        );
        assert_eq!(
            registry.name_at(GuestAddr::new(HOSTFN_BASE.get() + 1)),
            None
        );
        assert_eq!(registry.name_at(second.get()), Some("sym"));
        let slot = registry.slot(first).unwrap();
        assert_eq!(slot.calls(), 0);
        assert!(!slot.is_blocking());
        assert!(slot.original().is_none());
    }

    #[test]
    fn seal_publishes_the_entry_and_the_return_sentinel() {
        let registry = HostRegistry::new();
        let addr = registry.register("sym", nop).unwrap();
        registry.seal().unwrap();
        registry.seal().unwrap();
        assert_eq!(registry.phase(), RegistryPhase::Sealed);
        assert_eq!(registry.lookup(addr.get()), Some(HostCallTarget::Entry));
        assert_eq!(
            registry.lookup(GuestAddr::RETURN_TO_HOST),
            Some(HostCallTarget::ReturnSentinel)
        );
        assert_eq!(
            registry.lookup(GuestAddr::new(addr.get().get() + HOSTFN_STRIDE)),
            None
        );
        assert_eq!(registry.register("later", nop), Err(Error::AlreadySealed));
        assert_eq!(registry.slot(addr).unwrap().name(), "sym");
    }

    #[test]
    fn dispatch_counts_the_slot_and_runs_its_function() {
        static HITS: AtomicU64 = AtomicU64::new(0);
        extern "C" fn hit(_: *mut Cpu) {
            HITS.fetch_add(1, Ordering::Relaxed);
        }
        HITS.store(0, Ordering::Relaxed);
        let registry = HostRegistry::new();
        let blocking = registry.register("_ZN2nn2fs9CloseFileE", hit).unwrap();
        let quiet = registry.register("quiet", nop).unwrap();
        let mut cpu = fresh_cpu();
        cpu.pc = blocking.get().get();
        assert_eq!(registry.dispatch(&mut cpu), Err(Error::NotSealed));
        assert_eq!(HITS.load(Ordering::Relaxed), 0);
        registry.seal().unwrap();
        registry.dispatch(&mut cpu).unwrap();
        registry.dispatch(&mut cpu).unwrap();
        assert_eq!(HITS.load(Ordering::Relaxed), 2);
        assert_eq!(registry.calls(), 2);
        assert_eq!(registry.slot(blocking).unwrap().calls(), 2);
        assert!(registry.slot(blocking).unwrap().is_blocking());
        assert_eq!(registry.slot(quiet).unwrap().calls(), 0);
        cpu.pc = quiet.get().get() + 16;
        assert_eq!(
            registry.dispatch(&mut cpu),
            Err(Error::UnregisteredEntry { pc: cpu.pc })
        );
        assert_eq!(registry.calls(), 2);
    }

    #[test]
    fn call_guest_writes_arguments_and_restores_link_and_pc() {
        static HITS: AtomicU64 = AtomicU64::new(0);
        extern "C" fn hit(_: *mut Cpu) {
            HITS.fetch_add(1, Ordering::Relaxed);
        }
        HITS.store(0, Ordering::Relaxed);
        let registry = HostRegistry::new();
        let addr = registry.register("sym", hit).unwrap();
        let mut cpu = fresh_cpu();
        cpu.x[0] = 99;
        cpu.x[2] = 5;
        cpu.x[19] = 19;
        cpu.x[30] = 0x11;
        cpu.pc = 0x22;
        cpu.sp = 0x1000;
        let result = registry
            .call_guest(&mut cpu, addr.get(), CallArgs::new(&[7, 8]).unwrap())
            .unwrap();
        assert_eq!(result, 7);
        assert_eq!(cpu.x[0], 7);
        assert_eq!(cpu.x[1], 8);
        assert_eq!(cpu.x[2], 5);
        assert_eq!(cpu.x[19], 19);
        assert_eq!(cpu.x[30], 0x11);
        assert_eq!(cpu.pc, 0x22);
        assert_eq!(cpu.sp, 0x1000);
        assert_eq!(HITS.load(Ordering::Relaxed), 1);
        assert_eq!(registry.phase(), RegistryPhase::Sealed);
        assert_eq!(registry.calls(), 1);
    }

    #[test]
    fn call_guest_to_a_missing_address_restores_the_cpu() {
        let registry = HostRegistry::new();
        let mut cpu = fresh_cpu();
        cpu.x[30] = 0x11;
        cpu.pc = 0x22;
        cpu.sp = 0x1000;
        let missing = GuestAddr::new(0x40);
        let error = registry
            .call_guest(&mut cpu, missing, CallArgs::new(&[]).unwrap())
            .unwrap_err();
        assert_eq!(error, Error::UnregisteredEntry { pc: missing.get() });
        assert_eq!(cpu.x[30], 0x11);
        assert_eq!(cpu.pc, 0x22);
        assert_eq!(cpu.sp, 0x1000);
        assert_eq!(registry.phase(), RegistryPhase::Sealed);
    }

    #[test]
    fn a_jump_to_the_return_sentinel_is_an_error() {
        let registry = HostRegistry::new();
        registry.seal().unwrap();
        let mut cpu = fresh_cpu();
        cpu.pc = GuestAddr::RETURN_TO_HOST.get();
        cpu.x[0] = 0x42;
        assert_eq!(
            registry.dispatch(&mut cpu),
            Err(Error::ReturnSentinel { x0: 0x42 })
        );
        assert_eq!(cpu.pc, GuestAddr::RETURN_TO_HOST.get());
    }

    #[test]
    fn overrides_prefer_added_entries_and_observers_use_the_linked_table() {
        let registry = HostRegistry::new();
        let linked = [HostEntry {
            name: "shared",
            function: other,
        }];
        let observers = [
            HostEntry {
                name: "seen",
                function: nop,
            },
            HostEntry {
                name: "shared",
                function: other,
            },
        ];
        registry
            .install_table(HostTable::Overrides, &linked)
            .unwrap();
        registry
            .install_table(HostTable::Observers, &observers)
            .unwrap();
        registry.install_table(HostTable::Overrides, &[]).unwrap();
        assert_eq!(registry.table_size(HostTable::Overrides), 0);
        registry
            .install_table(HostTable::Overrides, &linked)
            .unwrap();
        registry.add_override("shared", nop).unwrap();
        registry.add_override("shared", other).unwrap();
        assert_eq!(registry.override_fn("shared"), Some(nop));
        assert_eq!(registry.override_fn("missing"), None);
        assert_eq!(registry.observer_fn("seen"), Some(nop));
        assert_eq!(registry.observer_fn("shared"), Some(other));
        assert_eq!(registry.table_size(HostTable::Overrides), 1);
        assert_eq!(registry.table_size(HostTable::Observers), 2);
        assert_eq!(registry.table_name(HostTable::Observers, 0), Some("seen"));
        assert_eq!(registry.table_name(HostTable::Observers, 2), None);
        registry.seal().unwrap();
        assert_eq!(
            registry.install_table(HostTable::Overrides, &[]),
            Err(Error::AlreadySealed)
        );
        assert_eq!(registry.table_size(HostTable::Overrides), 1);
    }

    #[test]
    fn add_override_stops_after_the_loader_and_at_the_cap() {
        let registry = HostRegistry::new();
        for _ in 0..MAX_ADDED_OVERRIDES {
            registry.add_override("probe", nop).unwrap();
        }
        assert_eq!(
            registry.add_override("probe", nop),
            Err(Error::TooManyAddedOverrides)
        );
        let open = HostRegistry::new();
        open.mark_modules_loaded();
        assert_eq!(
            open.add_override("probe", nop),
            Err(Error::OverrideAfterLoad)
        );
    }

    #[test]
    fn call_original_dispatches_the_recorded_guest_definition() {
        static ORIGINAL: AtomicU64 = AtomicU64::new(0);
        static OBSERVER: AtomicU64 = AtomicU64::new(0);
        extern "C" fn original(_: *mut Cpu) {
            ORIGINAL.fetch_add(1, Ordering::Relaxed);
        }
        extern "C" fn observer(_: *mut Cpu) {
            OBSERVER.fetch_add(1, Ordering::Relaxed);
        }
        ORIGINAL.store(0, Ordering::Relaxed);
        OBSERVER.store(0, Ordering::Relaxed);
        let registry = HostRegistry::new();
        let original_addr = GuestAddr::new(0x80);
        registry.register_host(original_addr, original).unwrap();
        let slot = registry
            .register_observer("obs", observer, original_addr)
            .unwrap();
        let again = registry
            .register_observer("obs", observer, original_addr)
            .unwrap();
        assert_eq!(slot, again);
        assert_eq!(registry.slot(slot).unwrap().original(), Some(original_addr));
        registry.seal().unwrap();
        let mut cpu = fresh_cpu();
        cpu.pc = slot.get().get();
        cpu.x[0] = 5;
        cpu.x[30] = 0x11;
        let saved_pc = cpu.pc;
        assert_eq!(registry.call_original(&mut cpu).unwrap(), 5);
        assert_eq!(ORIGINAL.load(Ordering::Relaxed), 1);
        assert_eq!(OBSERVER.load(Ordering::Relaxed), 0);
        assert_eq!(cpu.pc, saved_pc);
        assert_eq!(cpu.x[30], 0x11);
        assert_eq!(registry.calls(), 0);
    }

    #[test]
    fn call_original_rejects_a_plain_slot_without_changing_pc() {
        let registry = HostRegistry::new();
        let slot = registry.register("plain", nop).unwrap();
        let empty = registry
            .register_observer("empty", nop, GuestAddr::new(0))
            .unwrap();
        assert!(registry.slot(empty).unwrap().original().is_none());
        let mut cpu = fresh_cpu();
        cpu.pc = empty.get().get();
        assert_eq!(
            registry.call_original(&mut cpu),
            Err(Error::NotAnObserver {
                pc: empty.get().get()
            })
        );
        assert_eq!(cpu.pc, empty.get().get());
        assert_eq!(cpu.x[30], 0);
        cpu.pc = slot.get().get();
        cpu.x[30] = 3;
        assert_eq!(
            registry.call_original(&mut cpu),
            Err(Error::NotAnObserver {
                pc: slot.get().get()
            })
        );
        assert_eq!(cpu.pc, slot.get().get());
        assert_eq!(cpu.x[30], 3);
        cpu.pc = slot.get().get() + 1;
        assert_eq!(
            registry.call_original(&mut cpu),
            Err(Error::NotAnObserver {
                pc: slot.get().get() + 1
            })
        );
        assert_eq!(cpu.pc, slot.get().get() + 1);
        assert_eq!(cpu.x[30], 3);
    }

    #[test]
    fn report_lists_busy_slots_first_and_skips_zeros() {
        let registry = HostRegistry::new();
        let quiet = registry.register("quiet", nop).unwrap();
        let busy = registry.register("busy", nop).unwrap();
        let once = registry.register("once", nop).unwrap();
        let also = registry.register("also", nop).unwrap();
        registry.seal().unwrap();
        let mut cpu = fresh_cpu();
        cpu.pc = busy.get().get();
        registry.dispatch(&mut cpu).unwrap();
        registry.dispatch(&mut cpu).unwrap();
        cpu.pc = also.get().get();
        registry.dispatch(&mut cpu).unwrap();
        cpu.pc = once.get().get();
        registry.dispatch(&mut cpu).unwrap();
        assert_eq!(
            registry.report(),
            vec![
                CallCount {
                    name: "busy",
                    calls: 2,
                },
                CallCount {
                    name: "once",
                    calls: 1,
                },
                CallCount {
                    name: "also",
                    calls: 1,
                },
            ]
        );
        assert_eq!(registry.slot(quiet).unwrap().calls(), 0);
    }

    #[test]
    fn colliding_addresses_reach_their_own_functions() {
        static FIRST: AtomicU64 = AtomicU64::new(0);
        static SECOND: AtomicU64 = AtomicU64::new(0);
        extern "C" fn first(_: *mut Cpu) {
            FIRST.fetch_add(1, Ordering::Relaxed);
        }
        extern "C" fn second(_: *mut Cpu) {
            SECOND.fetch_add(1, Ordering::Relaxed);
        }
        FIRST.store(0, Ordering::Relaxed);
        SECOND.store(0, Ordering::Relaxed);
        let registry = HostRegistry::new();
        let low = GuestAddr::new(0x7020_0000_30);
        let high = GuestAddr::new(0x7020_0156_40);
        assert_eq!(host_hash(low.get()), host_hash(high.get()));
        registry.register_host(low, first).unwrap();
        registry.register_host(high, second).unwrap();
        assert_eq!(
            registry.register_host(low, first),
            Err(Error::DuplicateHost)
        );
        assert_eq!(
            registry.register_host(GuestAddr::new(0), nop),
            Err(Error::BadHostEntry)
        );
        registry.seal().unwrap();
        assert_eq!(registry.lookup(low), Some(HostCallTarget::Direct(first)));
        assert_eq!(registry.lookup(high), Some(HostCallTarget::Direct(second)));
        let mut cpu = fresh_cpu();
        cpu.pc = high.get();
        registry.dispatch(&mut cpu).unwrap();
        cpu.pc = low.get();
        registry.dispatch(&mut cpu).unwrap();
        assert_eq!(FIRST.load(Ordering::Relaxed), 1);
        assert_eq!(SECOND.load(Ordering::Relaxed), 1);
        assert_eq!(registry.calls(), 0);
    }

    #[test]
    fn a_full_host_call_table_cannot_seal() {
        let registry = HostRegistry::new();
        let base = HOSTFN_BASE.get();
        for index in 0..HOST_CALL_LIMIT {
            registry
                .register_host(GuestAddr::new(base + 4 * index as u64), nop)
                .unwrap();
        }
        assert_eq!(
            registry.register_host(GuestAddr::new(base + 4 * HOST_CALL_LIMIT as u64), nop),
            Err(Error::HostTableFull)
        );
        assert_eq!(registry.register("sym", nop), Err(Error::HostTableFull));
        assert!(registry.slot(HostFnAddr::from_index(0).unwrap()).is_none());
        assert_eq!(registry.seal(), Err(Error::HostTableFull));
        assert_eq!(registry.phase(), RegistryPhase::Open);
    }

    #[test]
    fn dispatch_releases_the_registry_before_the_host_function() {
        static REG: OnceLock<HostRegistry> = OnceLock::new();
        static SEEN: AtomicU64 = AtomicU64::new(0);
        extern "C" fn observer(_: *mut Cpu) {
            let calls = REG.get().unwrap().calls();
            SEEN.store(calls, Ordering::Relaxed);
        }
        SEEN.store(0, Ordering::Relaxed);
        let registry = REG.get_or_init(HostRegistry::new);
        if registry.phase() == RegistryPhase::Open {
            let addr = registry.register("reenter", observer).unwrap();
            registry.seal().unwrap();
            let mut cpu = fresh_cpu();
            cpu.pc = addr.get().get();
            registry.dispatch(&mut cpu).unwrap();
        }
        assert_eq!(SEEN.load(Ordering::Relaxed), 1);
    }
}
