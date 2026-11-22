//! Host-owned system SDK calls, backed by persistent identity and real clocks.

mod account;
mod app;
mod clock_wire;
mod fonts;
mod memory;
mod nfp;
mod oe;
mod offline;
mod table;
mod time;

use crate::{active, fault::BootFault};
pub(crate) use table::OVERRIDES;

pub(crate) struct State {
    pub account: ipc::system::Account,
    pub oe: Option<ipc::system::Oe>,
    pub time: ipc::system::Time,
    pub notifications: std::sync::Arc<ipc::system::Notify>,
    pub notification_enabled: [bool; 4],
    pub started: std::time::Instant,
    pub nfp: ipc::system::Nfp,
    pub fonts: ipc::system::Fonts,
    pub font_dir: Option<std::path::PathBuf>,
    pub font_addresses: [Option<u64>; 6],
    pub create_system_event: Option<u64>,
    pub nfp_events: std::collections::HashSet<u64>,
    pub reports: u64,
}

impl State {
    pub fn new(account: ipc::system::Account) -> Self {
        Self {
            account,
            oe: None,
            time: ipc::system::Time::install(),
            notifications: std::sync::Arc::new(ipc::system::Notify::install()),
            notification_enabled: [false; 4],
            started: std::time::Instant::now(),
            nfp: ipc::system::Nfp::install(),
            fonts: ipc::system::Fonts::install(),
            font_dir: None,
            font_addresses: [None; 6],
            create_system_event: None,
            nfp_events: std::collections::HashSet::new(),
            reports: 0,
        }
    }

    pub(crate) fn set_font_dir(&mut self, romfs: &std::path::Path) {
        self.font_dir = Some(romfs.join("../../firmware/shared-fonts"));
    }

    pub(crate) fn set_symbols(&mut self, symbols: &rt_module::SymbolTable) {
        self.create_system_event = symbols
            .get("_ZN2nn2os17CreateSystemEventEPNS0_15SystemEventTypeENS0_14EventClearModeEb")
            .map(|address| address.get());
    }

    /// Called on each real window focus change, as in gfx_window_focus_changed.
    pub(crate) fn set_focus(&mut self, in_focus: bool) -> Result<(), ipc::Error> {
        let assume_focus = input::assume_focus();
        self.oe()?.set_focus(in_focus, assume_focus);
        self.notifications.push(15);
        Ok(())
    }

    fn oe(&mut self) -> Result<&mut ipc::system::Oe, ipc::Error> {
        if self.oe.is_none() {
            let configured =
                std::env::var("TOTK_OPERATION_MODE").unwrap_or_else(|_| "docked".into());
            let mode = ipc::system::OperationMode::parse(&configured)?;
            let assume_focus = input::assume_focus();
            self.oe = Some(ipc::system::Oe::install(mode, assume_focus));
        }
        Ok(self.oe.as_mut().unwrap())
    }
}

fn state<T>(op: impl FnOnce(&mut State) -> Result<T, ipc::Error>) -> Result<T, BootFault> {
    let shared = active::with_rest(|rest| rest.system.clone());
    let mut state = shared.lock().map_err(|_| BootFault::Ipc {
        detail: ipc::Error::Fatal("system: state lock poisoned"),
    })?;
    op(&mut state).map_err(|detail| BootFault::Ipc { detail })
}

fn account<T>(
    op: impl FnOnce(&mut ipc::system::Account) -> Result<T, ipc::Error>,
) -> Result<T, BootFault> {
    let shared = active::with_rest(|rest| rest.system.clone());
    let mut state = shared.lock().map_err(|_| BootFault::Ipc {
        detail: ipc::Error::Fatal("account: state lock poisoned"),
    })?;
    op(&mut state.account).map_err(|detail| BootFault::Ipc { detail })
}

fn run(cpu: *mut cpu::Cpu, void: bool, op: impl FnOnce([u64; 8]) -> Result<u64, BootFault>) {
    run_with_cpu(cpu, void, |_, args| op(args));
}

fn run_with_cpu(
    cpu: *mut cpu::Cpu,
    void: bool,
    op: impl FnOnce(&mut cpu::Cpu, [u64; 8]) -> Result<u64, BootFault>,
) {
    if cpu.is_null() {
        return;
    }
    // SAFETY: synchronous dispatch provides exclusive access to this thread's CPU.
    let cpu = unsafe { &mut *cpu };
    if active::with_rest(|rest| rest.error.is_some()) {
        return;
    }
    let mut args = [0; 8];
    args.copy_from_slice(&cpu.x[..8]);
    match op(cpu, args) {
        Ok(value) => {
            if !void {
                cpu.x[0] = value;
            }
        }
        Err(fault) => active::with_rest(|rest| {
            if rest.error.is_none() {
                rest.error = Some(fault);
            }
        }),
    }
}
