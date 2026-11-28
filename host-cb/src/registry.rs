//! Host-function registry: binding, linked tables, sealing, and lock-free dispatch.

use std::fmt;
use std::sync::{Mutex, OnceLock};

use cpu::{Cpu, GuestFn};

use crate::table::{HostCallTable, HostCallTarget};
use crate::{
    CallArgs, Error, GuestAddr, HostEntry, HostFnAddr, HostSlot, HostTable, MAX_ADDED_OVERRIDES,
    MAX_HOST_FNS, RETURN_TO_HOST_NAME, blocks_virtual_core, slot_index,
};

/// Registry lifetime. Tables are fixed before guest threads start.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum RegistryPhase {
    Open,
    Sealed,
}

struct Slot {
    name: &'static str,
    function: GuestFn,
    original: u64,
    blocking: bool,
}

struct Inner {
    phase: RegistryPhase,
    slots: Vec<Slot>,
    added: Vec<HostEntry>,
    overrides: Vec<HostEntry>,
    observers: Vec<HostEntry>,
    loaded: bool,
    table: HostCallTable,
}

/// A sealed registered slot. Direct targets and observer routing are not
/// inferred from its name; consumers must qualify the actual function too.
pub struct RegisteredCall {
    address: HostFnAddr,
    name: &'static str,
    function: GuestFn,
    original: u64,
    blocking: bool,
}

impl RegisteredCall {
    pub fn address(&self) -> GuestAddr {
        self.address.get()
    }
    pub fn name(&self) -> &'static str {
        self.name
    }
    pub fn function(&self) -> GuestFn {
        self.function
    }
    pub fn is_observer(&self) -> bool {
        self.original != 0
    }
    pub fn is_blocking(&self) -> bool {
        self.blocking
    }

    /// Kept as an inline no-op while host callers retire per-slot call counting.
    #[inline(always)]
    pub fn record_call(&self) {}

    /// Enter this already resolved registration.
    #[inline(always)]
    pub fn invoke(&self, cpu: &mut Cpu) {
        (self.function)(cpu);
    }
}

struct Sealed {
    table: HostCallTable,
    slots: Box<[RegisteredCall]>,
}

impl Sealed {
    fn new(inner: &Inner) -> Self {
        Self {
            table: inner.table.clone(),
            slots: inner
                .slots
                .iter()
                .enumerate()
                .map(|(index, s)| RegisteredCall {
                    address: HostFnAddr::from_index(index as u32).expect("registered slot index"),
                    name: s.name,
                    function: s.function,
                    original: s.original,
                    blocking: s.blocking,
                })
                .collect(),
        }
    }

    fn slot(&self, address: u64) -> Option<&RegisteredCall> {
        self.slots.get(slot_index(address)?)
    }

    fn lookup(&self, address: u64) -> Option<HostCallTarget> {
        if self.slot(address).is_some() {
            Some(HostCallTarget::Entry)
        } else {
            self.table.lookup(address)
        }
    }

    fn original(&self, pc: u64) -> Result<u64, Error> {
        self.slot(pc)
            .map(|s| s.original)
            .filter(|pc| *pc != 0)
            .ok_or(Error::NotAnObserver { pc })
    }

    fn dispatch(&self, cpu: &mut Cpu) -> Result<(), Error> {
        if let Some(slot) = self.slot(cpu.pc) {
            slot.invoke(cpu);
            return Ok(());
        }
        let function = match self
            .table
            .lookup(cpu.pc)
            .ok_or(Error::UnregisteredEntry { pc: cpu.pc })?
        {
            HostCallTarget::Entry => return Err(Error::UnregisteredEntry { pc: cpu.pc }),
            HostCallTarget::ReturnSentinel => {
                return Err(Error::ReturnSentinel { x0: cpu.x[0] });
            }
            HostCallTarget::Direct(function) => function,
        };
        function(cpu);
        Ok(())
    }
}

/// Host-function registry. Sealed before guest threads start; sealed readers
/// never acquire the registration mutex.
pub struct HostRegistry {
    inner: Mutex<Inner>,
    sealed: OnceLock<Sealed>,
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
            sealed: OnceLock::new(),
            inner: Mutex::new(Inner {
                phase: RegistryPhase::Open,
                slots: Vec::new(),
                added: Vec::new(),
                overrides: Vec::new(),
                observers: Vec::new(),
                loaded: false,
                table: HostCallTable::new(),
            }),
        }
    }

    pub fn phase(&self) -> RegistryPhase {
        if self.sealed.get().is_some() {
            RegistryPhase::Sealed
        } else {
            self.lock().phase
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    pub fn seal(&self) -> Result<(), Error> {
        if self.sealed.get().is_some() {
            return Ok(());
        }
        let mut inner = self.lock();
        if inner.phase == RegistryPhase::Sealed {
            return Ok(());
        }
        inner.table.register(
            GuestAddr::RETURN_TO_HOST.get(),
            HostCallTarget::ReturnSentinel,
        )?;
        inner.table.mark_ready();
        assert!(
            self.sealed.set(Sealed::new(&inner)).is_ok(),
            "registry published twice"
        );
        inner.phase = RegistryPhase::Sealed;
        Ok(())
    }

    pub fn register(&self, name: &'static str, function: GuestFn) -> Result<HostFnAddr, Error> {
        self.bind(name, function, None)
    }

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
        if let Some(index) = inner
            .slots
            .iter()
            .position(|slot| slot.name == name && slot.function == function)
        {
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

    pub fn register_host(&self, addr: GuestAddr, function: GuestFn) -> Result<(), Error> {
        let mut inner = self.lock();
        if inner.phase != RegistryPhase::Open {
            return Err(Error::AlreadySealed);
        }
        inner
            .table
            .register(addr.get(), HostCallTarget::Direct(function))
    }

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

    pub fn mark_modules_loaded(&self) {
        self.lock().loaded = true;
    }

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

    pub fn override_fn(&self, name: &str) -> Option<GuestFn> {
        let inner = self.lock();
        find_fn(&inner.added, name).or_else(|| find_fn(&inner.overrides, name))
    }

    pub fn observer_fn(&self, name: &str) -> Option<GuestFn> {
        find_fn(&self.lock().observers, name)
    }

    pub fn table_size(&self, table: HostTable) -> usize {
        linked(&self.lock(), table).len()
    }

    pub fn table_name(&self, table: HostTable, index: usize) -> Option<&'static str> {
        linked(&self.lock(), table).get(index).map(|entry| entry.name)
    }

    pub fn retained_calls(&self) -> Option<&[RegisteredCall]> {
        Some(&self.sealed.get()?.slots)
    }

    pub fn addresses(&self) -> Vec<u64> {
        if let Some(sealed) = self.sealed.get() {
            return sealed.table.addresses();
        }
        self.lock().table.addresses()
    }

    pub fn name_at(&self, addr: GuestAddr) -> Option<&'static str> {
        if addr.is_return_sentinel() {
            return Some(RETURN_TO_HOST_NAME);
        }
        if let Some(sealed) = self.sealed.get() {
            return sealed.slot(addr.get()).map(|s| s.name);
        }
        let index = slot_index(addr.get())?;
        self.lock().slots.get(index).map(|slot| slot.name)
    }

    pub fn blocking_at(&self, addr: GuestAddr) -> Option<bool> {
        if let Some(sealed) = self.sealed.get() {
            return sealed.slot(addr.get()).map(|s| s.blocking);
        }
        let index = slot_index(addr.get())?;
        self.lock().slots.get(index).map(|slot| slot.blocking)
    }

    pub fn slot(&self, addr: HostFnAddr) -> Option<HostSlot> {
        let inner = self.lock();
        let slot = inner.slots.get(addr.index() as usize)?;
        Some(HostSlot::recorded(
            slot.name,
            slot.function,
            (slot.original != 0).then(|| GuestAddr::new(slot.original)),
            slot.blocking,
        ))
    }

    pub fn lookup(&self, addr: GuestAddr) -> Option<HostCallTarget> {
        self.sealed.get()?.lookup(addr.get())
    }

    pub fn dispatch(&self, cpu: &mut Cpu) -> Result<(), Error> {
        self.sealed.get().ok_or(Error::NotSealed)?.dispatch(cpu)
    }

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

    pub fn call_original(&self, cpu: &mut Cpu) -> Result<u64, Error> {
        let original = if let Some(sealed) = self.sealed.get() {
            sealed.original(cpu.pc)?
        } else {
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
