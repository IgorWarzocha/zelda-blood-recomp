//! Host callback surface.
//!
//! Owns registration of host functions at synthetic guest addresses, the
//! override and observer tables, and the calls between host and guest
//! (`rt_call`, `rt_original`). The guest register file and [`GuestFn`] live in
//! `cpu`. Dispatch owns the flat guest-address table. The loader owns linked
//! modules. This crate does not build either.
//!
//! Numbers follow `runtime/host.h` and `runtime/hostfn.c` (LAS Recomp, MIT,
//! Copyright (c) 2026 Peiikai). Registration, sealing, and calls are stubs.

#![forbid(unsafe_code)]

use std::fmt;

use cpu::{Cpu, GuestFn};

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
pub const HOSTFN_BASE: GuestAddr = GuestAddr::new(0x7020_0000_0000);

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
/// `calls` is a plain counter here. After seal, the C runtime increments it
/// atomically. `original` is the guest definition an observer wraps.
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

/// Registry lifetime. The C tables are fixed before guest threads start.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum RegistryPhase {
    /// `hostfn_register` and `hostfn_add_override` are still allowed.
    Open,
    /// `hostfn_seal` has run. Registration is closed. Lookups take no lock.
    Sealed,
}

/// Why a host-callback operation did not finish.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    /// Stub. The operation is named and not implemented.
    NotImplemented,
    /// `hostfn_register`: null name or function. Safe Rust cannot pass either.
    EmptyEntry,
    /// `hostfn_register` after `hostfn_seal`.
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
    NotAnObserver,
    /// Entry trampoline saw an address with no slot.
    UnregisteredEntry,
    /// Address is not a stride-aligned slot below the return sentinel.
    MalformedAddress,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::NotImplemented => write!(f, "host callback surface is not implemented"),
            Error::EmptyEntry => write!(f, "hostfn_register: empty entry"),
            Error::AlreadySealed => write!(f, "hostfn_register after hostfn_seal"),
            Error::TooManyHostFns => {
                write!(f, "hostfn_register: more than {MAX_HOST_FNS} host functions")
            }
            Error::WindowFull => write!(f, "hostfn_register: host-function window full"),
            Error::OverrideAfterLoad => write!(f, "hostfn_add_override after ldr_load"),
            Error::TooManyAddedOverrides => {
                write!(f, "hostfn_add_override: more than {MAX_ADDED_OVERRIDES}")
            }
            Error::BadArgumentCount => write!(f, "rt_call: more than {MAX_CALL_ARGS} arguments"),
            Error::NotAnObserver => {
                write!(f, "rt_original: not inside an observer with a guest definition")
            }
            Error::UnregisteredEntry => {
                write!(f, "host function call: no host function registered there")
            }
            Error::MalformedAddress => {
                write!(f, "address is not a synthetic host-function slot")
            }
        }
    }
}

impl std::error::Error for Error {}

/// Host-function registry.
///
/// The C runtime keeps this state in the process and seals it before guest
/// threads start. Call counters and the entry trampoline are not live here.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HostRegistry {
    phase: RegistryPhase,
    slots: Vec<HostSlot>,
    added_overrides: Vec<HostEntry>,
}

impl HostRegistry {
    pub fn new() -> Self {
        Self {
            phase: RegistryPhase::Open,
            slots: Vec::new(),
            added_overrides: Vec::new(),
        }
    }

    pub const fn phase(&self) -> RegistryPhase {
        self.phase
    }

    fn pending<T>(&self) -> Result<T, Error> {
        match self.phase {
            RegistryPhase::Open | RegistryPhase::Sealed => Err(Error::NotImplemented),
        }
    }

    /// `hostfn_register`. Same `(name, function)` pair returns the same address.
    /// Allowed only while [`RegistryPhase::Open`]. Does not insert a slot.
    pub fn register(
        &mut self,
        name: &'static str,
        function: GuestFn,
    ) -> Result<HostFnAddr, Error> {
        let _bind = (name, function, self.slots.len());
        self.pending()
    }

    /// `hostfn_register_observer`. Records the guest definition `rt_original` calls.
    /// Does not insert a slot.
    pub fn register_observer(
        &mut self,
        name: &'static str,
        function: GuestFn,
        original: GuestAddr,
    ) -> Result<HostFnAddr, Error> {
        let _bind = (name, function, original, self.slots.len());
        self.pending()
    }

    /// `hostfn_add_override`. A probe override outside the linker table, before load.
    /// Does not record the entry.
    pub fn add_override(&mut self, name: &'static str, function: GuestFn) -> Result<(), Error> {
        let _bind = (name, function, self.added_overrides.len());
        self.pending()
    }

    /// `hostfn_override`. `Ok(None)` when no override is bound. Stub.
    pub fn override_fn(&self, name: &str) -> Result<Option<GuestFn>, Error> {
        let _name = name;
        self.pending()
    }

    /// `hostfn_observer`. `Ok(None)` when no observer is bound. Stub.
    pub fn observer_fn(&self, name: &str) -> Result<Option<GuestFn>, Error> {
        let _name = name;
        self.pending()
    }

    /// `hostfn_name`. [`GuestAddr::RETURN_TO_HOST`] is [`RETURN_TO_HOST_NAME`].
    /// Any other address is a stub.
    pub fn name_at(&self, addr: GuestAddr) -> Result<Option<&str>, Error> {
        let _addr = addr;
        self.pending()
    }

    /// `hostfn_seal`. Idempotent in C: registers the return sentinel and asks
    /// dispatch to build its table. This stub does not change [`Self::phase`].
    pub fn seal(&mut self) -> Result<(), Error> {
        self.pending()
    }

    /// `hostfn_calls`. Total calls across slots. Stub.
    pub fn calls(&self) -> Result<u64, Error> {
        let _slots = self.slots.len();
        self.pending()
    }

    /// `hostfn_report`. Per-function counts, busiest first. Stub.
    pub fn report(&self) -> Result<(), Error> {
        self.pending()
    }

    /// `hostfn_table_size`. Linked entries in `table`, not probe overrides. Stub.
    pub fn table_size(&self, table: HostTable) -> Result<usize, Error> {
        let _table = table;
        self.pending()
    }

    /// `hostfn_table_name`. `Ok(None)` past the end of `table`. Stub.
    pub fn table_name(&self, table: HostTable, index: usize) -> Result<Option<&str>, Error> {
        let _query = (table, index);
        self.pending()
    }

    /// `rt_call`. Writes `args` into `x0`..`x7`, sets `x30` to the return
    /// sentinel, runs the guest, restores `x30` and `pc`, and returns `x0`.
    /// Does not touch `sp`. Seals on first use in C. Stub.
    pub fn call_guest(
        &mut self,
        cpu: *mut Cpu,
        target: GuestAddr,
        args: CallArgs,
    ) -> Result<u64, Error> {
        let _call = (cpu, target, args.len());
        self.pending()
    }

    /// `rt_original`. From an observer, calls that slot's guest definition
    /// with the current `x0`..`x7` and returns `x0`. Uses `cpu.pc`. Stub.
    pub fn call_original(&mut self, cpu: *mut Cpu) -> Result<u64, Error> {
        let _cpu = cpu;
        self.pending()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    extern "C" fn nop(_: *mut Cpu) {}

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
    fn a_new_registry_is_open() {
        let mut registry = HostRegistry::new();
        assert_eq!(registry.phase(), RegistryPhase::Open);
        assert_eq!(registry.register("sym", nop), Err(Error::NotImplemented));
        assert_eq!(registry.phase(), RegistryPhase::Open);
    }
}
