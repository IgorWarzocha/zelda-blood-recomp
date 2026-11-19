//! NVN bootstrap and graphics SDK callbacks. The runtime mutex is released
//! before executing guest memory callbacks, which may reenter NVN.
mod access;
mod invoke;
pub(crate) mod native_guard;
mod preparation;
mod progress;
mod visibility;
use access::{state, try_state, wait_on, wait_until};
mod procs;
mod worker;
pub(crate) use invoke::drive_cpu_access;
use invoke::invoke;
pub(crate) use progress::Progress;
pub(crate) use worker::ReplayWorker;
mod sdk;
mod table;
mod vi;

use crate::{active, fault::BootFault};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

pub(crate) use table::OVERRIDES;

pub(crate) struct State {
    pub(super) runtime: nvn_old::native::Runtime,
    pub(super) nv: ipc::graphics::Nv,
    pub(super) identities: Option<[u64; 3]>,
    pub(super) procedures: BTreeMap<&'static str, u64>,
    pub(super) event_functions: Option<(u64, u64)>,
    pub(super) vsync: Option<crate::presentation::Vsync>,
    pub(super) vsync_address: Option<u64>,
}

impl State {
    pub(crate) fn new(space: Arc<Mutex<memory::AddressSpace>>) -> Self {
        Self {
            runtime: nvn_old::native::Runtime::new(space),
            nv: ipc::graphics::Nv::install(),
            identities: None,
            procedures: BTreeMap::new(),
            event_functions: None,
            vsync: None,
            vsync_address: None,
        }
    }

    pub(crate) fn set_procedures(&mut self, procedures: BTreeMap<&'static str, u64>) {
        self.procedures = procedures;
    }
    pub(crate) fn cpu_access_reservations(&self) -> nvn_old::CpuAccessReservations {
        self.runtime.cpu_access_reservations()
    }
    pub(crate) fn cpu_api(&self) -> nvn_old::native::CpuApi {
        self.runtime.cpu_api()
    }
    pub(crate) fn set_present_hooks(
        &mut self,
        before: nvn_old::native::BeforePresent,
        after: nvn_old::native::AfterPresent,
    ) {
        self.runtime.set_present_hooks(before, after);
    }
    pub(crate) fn set_symbols(
        &mut self,
        symbols: &rt_module::SymbolTable,
    ) -> Result<(), BootFault> {
        let get = |name| {
            symbols
                .get(name)
                .map(|address| address.get())
                .ok_or(BootFault::NoSymbol { name })
        };
        self.event_functions = Some((
            get("_ZN2nn2os17CreateSystemEventEPNS0_15SystemEventTypeENS0_14EventClearModeEb")?,
            get("_ZN2nn2os30GetWritableHandleOfSystemEventEPKNS0_15SystemEventTypeE")?,
        ));
        Ok(())
    }

    pub(crate) fn open_renderer(&mut self, cache: &std::path::Path) -> Result<(), BootFault> {
        eprintln!("graphics: guest NVN backend = nvn-old");
        self.runtime
            .set_counter_clock(crate::ticks::now, crate::ticks::HZ)
            .map_err(fault)?;
        let window = input::window::GameWindow::attached();
        let extensions = window.instance_extensions();
        if extensions.is_empty() {
            return Err(fault("SDL game window is not available"));
        }
        self.runtime
            .open_renderer_preparing_on(
                cache,
                extensions,
                |instance| {
                    input::window::GameWindow::attached()
                        .surface(input::window::GraphicsPtr(instance as usize))
                        .0 as u64
                },
                || {
                    let window = input::window::GameWindow::attached();
                    if window.close_requested() {
                        return Err(nvn_old::native::Error::Unsupported(
                            "window closed during pipeline preparation".into(),
                        ));
                    }
                    let size = window.client_size();
                    Ok(Some([size.width.max(0) as u32, size.height.max(0) as u32]))
                },
            )
            .map_err(fault)
    }
}

pub(crate) fn register_procs(
    registry: &host_cb::HostRegistry,
) -> Result<BTreeMap<&'static str, u64>, BootFault> {
    let mut table = BTreeMap::new();
    for &(name, function) in procs::PROCEDURE_GROUPS
        .iter()
        .flat_map(|group| group.iter())
    {
        let address = registry
            .register(name, function)
            .map_err(BootFault::Host)?
            .get()
            .get();
        table.insert(name, address);
    }
    let address = registry
        .register("nvn:nvnDeviceGetProcAddress", sdk::get_proc)
        .map_err(BootFault::Host)?
        .get()
        .get();
    table.insert("nvnDeviceGetProcAddress", address);
    Ok(table)
}

pub(super) fn fault(detail: impl std::fmt::Debug) -> BootFault {
    BootFault::Graphics {
        detail: format!("{detail:?}"),
    }
}

pub(super) fn run(cpu: *mut cpu::Cpu, body: impl FnOnce(&mut cpu::Cpu) -> Result<(), BootFault>) {
    if cpu.is_null() {
        return;
    }
    // SAFETY: the native dispatcher lends its live register file exclusively.
    let cpu = unsafe { &mut *cpu };
    if active::with_rest(|rest| rest.error.is_some()) {
        return;
    }
    if let Err(error) = body(cpu) {
        active::with_rest(|rest| rest.error = Some(error));
    }
}

pub(super) fn read(address: u64, size: usize) -> Result<Vec<u8>, BootFault> {
    active::with_space(|space| {
        let mut bytes = vec![0; size];
        space.read(memory::GuestAddr::new(address), &mut bytes)?;
        Ok(bytes)
    })
    .map_err(|detail| BootFault::Memory { detail })
}

pub(super) fn write(address: u64, bytes: &[u8]) -> Result<(), BootFault> {
    active::with_space(|space| space.write(memory::GuestAddr::new(address), bytes))
        .map_err(|detail| BootFault::Memory { detail })
}

fn name(address: u64) -> Result<String, BootFault> {
    let mut bytes = Vec::new();
    for offset in 0..128 {
        let byte = read(
            address
                .checked_add(offset)
                .ok_or_else(|| fault("procedure name overflow"))?,
            1,
        )?[0];
        if byte == 0 {
            return String::from_utf8(bytes).map_err(fault);
        }
        bytes.push(byte);
    }
    Err(fault("unterminated NVN procedure name"))
}
