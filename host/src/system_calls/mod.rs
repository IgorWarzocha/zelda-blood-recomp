//! Host-owned system SDK calls, backed by persistent identity and real clocks.

mod time;

use crate::{active, fault::BootFault};
use host_cb::HostEntry;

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

mod mem {
    use crate::{active, fault::BootFault};
    use memory::GuestAddr;

    pub(super) fn read<const N: usize>(
        cpu: &mut cpu::Cpu,
        addr: u64,
    ) -> Result<[u8; N], BootFault> {
        crate::graphics::admit_cpu_ranges(cpu, &[(addr, N as u64)])?;
        active::with_space(|space| {
            let mut bytes = [0; N];
            space.read(GuestAddr::new(addr), &mut bytes)?;
            Ok(bytes)
        })
        .map_err(|detail| BootFault::Memory { detail })
    }

    pub(super) fn writable(addr: u64, size: u64) -> Result<(), BootFault> {
        active::with_space(|space| {
            if space.writable(GuestAddr::new(addr), size) {
                Ok(())
            } else {
                Err(memory::Error::NotWritable { addr, size })
            }
        })
        .map_err(|detail| BootFault::Memory { detail })
    }

    pub(super) fn write(cpu: &mut cpu::Cpu, addr: u64, bytes: &[u8]) -> Result<(), BootFault> {
        crate::graphics::admit_cpu_write_ranges(cpu, &[(addr, bytes.len() as u64)])?;
        active::with_space(|space| space.write(GuestAddr::new(addr), bytes))
            .map_err(|detail| BootFault::Memory { detail })
    }

    pub(super) fn uid(cpu: &mut cpu::Cpu, addr: u64) -> Result<ipc::system::Uid, BootFault> {
        Ok(ipc::system::Uid::from_bytes(read(cpu, addr)?))
    }

    pub(super) fn user(
        cpu: &mut cpu::Cpu,
        addr: u64,
    ) -> Result<ipc::system::UserHandle, BootFault> {
        let bytes = read::<24>(cpu, addr)?;
        Ok(ipc::system::UserHandle {
            uid: ipc::system::Uid::from_bytes(bytes[..16].try_into().unwrap()),
            token: u64::from_le_bytes(bytes[16..].try_into().unwrap()),
        })
    }
}

mod account_calls {
    use super::{account, mem, run, run_with_cpu};
    use ipc::system::ACCOUNT_INVALID;

    pub(super) extern "C" fn initialize(cpu: *mut cpu::Cpu) {
        run(cpu, true, |_| {
            account(|account| Ok(account.uid()))?;
            Ok(0)
        });
    }

    pub(super) extern "C" fn open(cpu: *mut cpu::Cpu) {
        run_with_cpu(cpu, false, |cpu, a| {
            mem::writable(a[0], 24)?;
            let Some(handle) = account(|account| account.open_preselected())? else {
                return Ok(0);
            };
            let mut bytes = [0; 24];
            bytes[..16].copy_from_slice(&handle.uid.to_bytes());
            bytes[16..].copy_from_slice(&handle.token.to_le_bytes());
            mem::write(cpu, a[0], &bytes)?;
            Ok(1)
        });
    }

    pub(super) extern "C" fn close(cpu: *mut cpu::Cpu) {
        run_with_cpu(cpu, true, |cpu, a| {
            let handle = mem::user(cpu, a[0])?;
            account(|account| account.close(handle))?;
            Ok(0)
        });
    }

    pub(super) extern "C" fn user_id(cpu: *mut cpu::Cpu) {
        run_with_cpu(cpu, false, |cpu, a| {
            if a[0] == 0 || a[1] == 0 {
                return Ok(ACCOUNT_INVALID.0.into());
            }
            mem::writable(a[0], 16)?;
            let handle = mem::user(cpu, a[1])?;
            match account(|account| Ok(account.user_id(handle)))? {
                Ok(uid) => {
                    mem::write(cpu, a[0], &uid.to_bytes())?;
                    Ok(0)
                }
                Err(result) => Ok(result.0.into()),
            }
        });
    }

    pub(super) extern "C" fn last_opened(cpu: *mut cpu::Cpu) {
        run_with_cpu(cpu, false, |cpu, a| {
            mem::writable(a[0], 16)?;
            let uid = account(|account| Ok(account.last_opened()))?;
            mem::write(cpu, a[0], &uid.to_bytes())?;
            Ok(0)
        });
    }

    pub(super) extern "C" fn exists(cpu: *mut cpu::Cpu) {
        run_with_cpu(cpu, false, |cpu, a| {
            if a[0] == 0 || a[1] == 0 {
                return Ok(ACCOUNT_INVALID.0.into());
            }
            mem::writable(a[0], 1)?;
            let uid = mem::uid(cpu, a[1])?;
            let exists = account(|account| Ok(account.exists(uid)))?;
            mem::write(cpu, a[0], &[u8::from(exists)])?;
            Ok(0)
        });
    }

    pub(super) extern "C" fn nickname(cpu: *mut cpu::Cpu) {
        run_with_cpu(cpu, false, |cpu, a| {
            if a[0] == 0 || a[1] == 0 {
                return Ok(ACCOUNT_INVALID.0.into());
            }
            mem::writable(a[0], 33)?;
            let uid = mem::uid(cpu, a[1])?;
            match account(|account| Ok(account.nickname(uid)))? {
                Ok(name) => {
                    mem::write(cpu, a[0], &name)?;
                    Ok(0)
                }
                Err(result) => Ok(result.0.into()),
            }
        });
    }
}

mod oe {
    //! Host application environment, not fabricated remote service replies.

    use super::{mem, run, run_with_cpu, state};
    use ipc::system::{Oe, desired_language};

    macro_rules! query {
        ($name:ident, $body:expr) => {
            pub(super) extern "C" fn $name(cpu: *mut cpu::Cpu) {
                run(cpu, false, |_| state($body));
            }
        };
    }
    query!(operation_mode, |s| Ok(s.oe()?.operation_mode()));
    query!(performance_mode, |s| Ok(s.oe()?.performance_mode()));
    query!(focus, |s| Ok(s.oe()?.focus_state() as u64));
    query!(active_time, |s| Ok(s.started.elapsed().as_nanos() as u64));
    query!(graphics_scale, |_| Ok(Oe::graphics_scale()));
    query!(previous_program, |_| Ok(
        ipc::system::previous_program_index() as u64
    ));
    query!(aruid, |_| Ok(ipc::system::applet_resource_user_id()));

    pub(super) extern "C" fn initialize(cpu: *mut cpu::Cpu) {
        run(cpu, true, |_| {
            state(|s| {
                s.oe()?;
                Ok(())
            })?;
            eprintln!("oe: application environment: a local host process");
            Ok(0)
        });
    }

    pub(super) extern "C" fn language(cpu: *mut cpu::Cpu) {
        run(cpu, false, |_| {
            let code = std::env::var("TOTK_LANG").ok();
            let locale = std::env::var("TOTK_LOCALE").ok();
            let host = ["LC_ALL", "LC_MESSAGES", "LANG"]
                .into_iter()
                .find_map(|key| std::env::var(key).ok().filter(|value| !value.is_empty()))
                .unwrap_or_else(|| "en-US".into());
            let host = host.split(['.', '@']).next().unwrap_or(&host);
            state(|_| desired_language(code.as_deref(), locale.as_deref(), host))
        });
    }

    pub(super) extern "C" fn display_version(cpu: *mut cpu::Cpu) {
        run_with_cpu(cpu, false, |cpu, a| {
            let configured = std::env::var("TOTK_DISPLAY_VERSION").ok();
            let bytes = state(|_| Oe::display_version(a[0] != 0, configured.as_deref()))?;
            mem::write(cpu, a[0], &bytes)?;
            Ok(0)
        });
    }

    pub(super) extern "C" fn performance_config(cpu: *mut cpu::Cpu) {
        run(cpu, true, |a| {
            state(|_| Oe::set_performance_configuration(a[0] as i32))?;
            eprintln!(
                "oe: performance mode {} configuration {:#x}: the host OS schedules the CPU",
                a[0] as i32, a[1] as u32
            );
            Ok(0)
        });
    }
    pub(super) extern "C" fn cpu_boost(cpu: *mut cpu::Cpu) {
        run(cpu, true, |a| {
            state(|_| Oe::set_cpu_boost(a[0] as i32))?;
            Ok(0)
        });
    }
    pub(super) extern "C" fn focus_mode(cpu: *mut cpu::Cpu) {
        run(cpu, true, |a| {
            state(|s| s.oe()?.set_focus_handling(a[0] as i32))?;
            Ok(0)
        });
    }

    macro_rules! notification {
        ($name:ident, $index:expr) => {
            pub(super) extern "C" fn $name(cpu: *mut cpu::Cpu) {
                run(cpu, true, |a| {
                    state(|s| {
                        s.notification_enabled[$index] = a[0] as u8 != 0;
                        Ok(())
                    })?;
                    Ok(0)
                });
            }
        };
    }
    notification!(resume_enabled, 0);
    notification!(operation_enabled, 1);
    notification!(performance_enabled, 2);
    notification!(graphics_enabled, 3);

    pub(super) extern "C" fn launch_parameter(cpu: *mut cpu::Cpu) {
        run_with_cpu(cpu, false, |cpu, a| {
            // Direct host launch has no system-applet launch parameter.
            if a[0] != 0 {
                mem::write(cpu, a[0], &0u64.to_le_bytes())?;
            }
            Ok(0)
        });
    }
    pub(super) extern "C" fn try_pop(cpu: *mut cpu::Cpu) {
        run_with_cpu(cpu, false, |cpu, a| {
            if a[0] != 0 {
                mem::writable(a[0], 4)?;
            }
            let message = state(|s| Ok(s.notifications.try_pop()))?;
            if let Some(message) = message {
                if a[0] != 0 {
                    mem::write(cpu, a[0], &message.to_le_bytes())?;
                }
                Ok(1)
            } else {
                Ok(0)
            }
        });
    }

    pub(super) extern "C" fn pop(cpu: *mut cpu::Cpu) {
        if cpu.is_null() {
            return;
        }
        // SAFETY: callback exclusively owns the live continuation's CPU.
        let cpu = unsafe { &mut *cpu };
        if crate::active::with_rest(|rest| rest.error.is_some()) {
            return;
        }
        // Pop returns the message in x0, not through a guest output pointer.
        // Drop the State mutex before parking or progressing other guest threads.
        let outcome = (|| {
            let queue = state(|s| Ok(s.notifications.clone()))?;
            let workers = crate::active::with_rest(|rest| rest.workers.clone());
            workers.wait_host_external(cpu, queue.progress(), None, || Ok(queue.try_pop()))
        })();
        match outcome {
            Ok(message) => cpu.x[0] = u64::from(message),
            Err(error) => crate::active::with_rest(|rest| {
                if rest.error.is_none() {
                    rest.error = Some(error);
                }
            }),
        }
    }
    pub(super) extern "C" fn get_balance(cpu: *mut cpu::Cpu) {
        run_with_cpu(cpu, true, |cpu, a| {
            for addr in [a[0], a[1]] {
                if addr != 0 {
                    mem::writable(addr, 4)?;
                }
            }
            let balance = state(|s| Ok(s.oe()?.balance()))?;
            for (addr, value) in [a[0], a[1]].into_iter().zip(balance) {
                if addr != 0 {
                    mem::write(cpu, addr, &value.to_le_bytes())?;
                }
            }
            Ok(0)
        });
    }
    pub(super) extern "C" fn set_balance(cpu: *mut cpu::Cpu) {
        if cpu.is_null() {
            return;
        }
        // SAFETY: copy the two AAPCS64 s-register arguments before run borrows CPU.
        let (left, right) = unsafe {
            (
                f32::from_bits((*cpu).v[0] as u32),
                f32::from_bits((*cpu).v[1] as u32),
            )
        };
        run(cpu, true, |_| {
            state(|s| s.oe()?.set_balance(left, right))?;
            Ok(0)
        });
    }
    pub(super) extern "C" fn finish_logo(cpu: *mut cpu::Cpu) {
        run(cpu, true, |_| {
            eprintln!("oe: the game finished its startup logo");
            Ok(0)
        });
    }
    pub(super) extern "C" fn inactivity_extended(cpu: *mut cpu::Cpu) {
        // Host application lifetime is not governed by console inactivity timers.
        run(cpu, true, |_| Ok(0));
    }
}

mod offline {
    //! Explicit offline policy, matching the reference's NIFM API surface.
    use super::{mem, run, run_with_cpu, state};

    pub(super) extern "C" fn initialize(cpu: *mut cpu::Cpu) {
        run(cpu, false, |_| {
            eprintln!("nifm: offline runtime; network requests cannot connect");
            Ok(ipc::system::Nifm::install().initialize().0.into())
        });
    }
    pub(super) extern "C" fn unavailable(cpu: *mut cpu::Cpu) {
        run(cpu, false, |_| Ok(ipc::system::Nifm::install().offline()));
    }
    pub(super) extern "C" fn proxy(cpu: *mut cpu::Cpu) {
        run_with_cpu(cpu, false, |cpu, a| {
            let mut bytes = [0; ipc::system::PROXY_BYTES];
            let has_out = a[0] != 0;
            let result = state(|_| {
                ipc::system::Nifm::install().proxy_setting(has_out.then_some(&mut bytes))
            })?;
            mem::write(cpu, a[0], &bytes)?;
            Ok(result.0.into())
        });
    }
}

mod app {
    //! Host-owned application services; no Horizon service is fabricated.

    use super::{run, state};

    pub(super) extern "C" fn addon_initialize(cpu: *mut cpu::Cpu) {
        run(cpu, true, |_| {
            eprintln!("aoc: no add-on content configured");
            Ok(0)
        });
    }

    pub(super) extern "C" fn addon_count(cpu: *mut cpu::Cpu) {
        run(cpu, false, |_| Ok(ipc::system::addon_count()));
    }

    pub(super) extern "C" fn addon_list(cpu: *mut cpu::Cpu) {
        run(cpu, false, |a| {
            state(|_| ipc::system::list_addon(a[1] as i32, a[2] as i32))
        });
    }

    pub(super) extern "C" fn report_save(cpu: *mut cpu::Cpu) {
        run(cpu, false, |_| {
            state(|s| {
                s.reports = s.reports.saturating_add(1);
                if s.reports % 100 == 1 {
                    eprintln!(
                        "prepo: play report kept local (not sent), {} so far",
                        s.reports
                    );
                }
                Ok(u64::from(ipc::system::prepo_save().0))
            })
        });
    }

    pub(super) extern "C" fn report_no_transmission(cpu: *mut cpu::Cpu) {
        run(cpu, false, |_| {
            Ok(u64::from(ipc::system::prepo_transmit().0))
        });
    }

    pub(super) extern "C" fn show_error(cpu: *mut cpu::Cpu) {
        run(cpu, true, |a| {
            let result = a[0] as u32;
            eprintln!(
                "err: game error dialog {:04}-{:04} (result {result:#x})",
                2000 + (result & 0x1ff),
                (result >> 9) & 0x1fff
            );
            Ok(0)
        });
    }

    macro_rules! local_init {
        ($name:ident, $message:literal) => {
            pub(super) extern "C" fn $name(cpu: *mut cpu::Cpu) {
                run(cpu, true, |_| {
                    eprintln!($message);
                    Ok(0)
                });
            }
        };
    }
    local_init!(diag_startup, "diag: host diagnostics");
    local_init!(error_context, "err: error contexts stay local");
    local_init!(parental_initialize, "pctl: no parental controls");
    local_init!(
        abort_observer,
        "diag: the host crash reporter observes aborts"
    );

    pub(super) extern "C" fn album_orientation(cpu: *mut cpu::Cpu) {
        // There is no host console capture album.
        run(cpu, true, |_| Ok(0));
    }

    pub(super) extern "C" fn exit_section(cpu: *mut cpu::Cpu) {
        // No host system applet produces an exit request.
        run(cpu, true, |_| Ok(0));
    }
}

mod nfp {
    //! NFC state and a genuine, initially clear availability event.

    use super::{mem, run, run_with_cpu, state};
    use crate::{active, fault::BootFault};

    macro_rules! query {
        ($name:ident, $body:expr) => {
            pub(super) extern "C" fn $name(cpu: *mut cpu::Cpu) {
                run(cpu, false, |_| state($body));
            }
        };
    }
    query!(initialize, |s| Ok(u64::from(s.nfp.initialize().0)));
    query!(finalize, |s| Ok(u64::from(s.nfp.finalize().0)));
    query!(get_state, |s| Ok(s.nfp.state()));
    query!(device_state, |s| Ok(s.nfp.device_state()));
    query!(no_device, |s| Ok(u64::from(s.nfp.no_device().0)));

    pub(super) extern "C" fn list(cpu: *mut cpu::Cpu) {
        run_with_cpu(cpu, false, |cpu, a| {
            if a[1] != 0 {
                mem::write(cpu, a[1], &0i32.to_le_bytes())?;
            }
            Ok(u64::from(ipc::system::NFP_DEVICE_NOT_FOUND.0))
        });
    }

    pub(super) extern "C" fn availability(cpu: *mut cpu::Cpu) {
        if cpu.is_null() {
            return;
        }
        // SAFETY: synchronous callback owns its live register file, including nested guest calls.
        let cpu = unsafe { &mut *cpu };
        if active::with_rest(|rest| rest.error.is_some()) {
            return;
        }
        if let Err(error) = bind_availability(cpu) {
            active::with_rest(|rest| rest.error = Some(error));
        }
    }

    fn bind_availability(cpu: &mut cpu::Cpu) -> Result<(), BootFault> {
        let address = cpu.x[0];
        state(|s| s.nfp.availability_event(address))?;
        if state(|s| Ok(s.nfp_events.contains(&address)))? {
            cpu.x[0] = 0;
            return Ok(());
        }
        let create = state(|s| {
            s.create_system_event.ok_or(ipc::Error::Fatal(
                "nn::nfp::AttachAvailabilityChangeEvent: CreateSystemEvent was not installed",
            ))
        })?;
        // Manual clear, interprocess: same SystemEvent construction as the C runtime.
        crate::enter::call_guest(cpu, create, &[address, 0, 1])?;
        if cpu.x[0] as u32 != 0 {
            return Err(BootFault::Ipc {
                detail: ipc::Error::Fatal(
                    "nn::nfp::AttachAvailabilityChangeEvent: CreateSystemEvent failed",
                ),
            });
        }
        state(|s| {
            s.nfp_events.insert(address);
            Ok(())
        })?;
        cpu.x[0] = 0;
        Ok(())
    }
}

mod fonts {
    //! Real firmware fonts, copied once into persistent guest-visible allocations.

    use std::path::PathBuf;

    use super::{run, state};
    use crate::{active, fault::BootFault};

    pub(super) extern "C" fn load_state(cpu: *mut cpu::Cpu) {
        run(cpu, false, |a| state(|s| s.fonts.load_state(a[0] as i32)));
    }

    pub(super) extern "C" fn address(cpu: *mut cpu::Cpu) {
        run(cpu, false, |a| load(a[0] as i32).map(|font| font.0));
    }

    pub(super) extern "C" fn size(cpu: *mut cpu::Cpu) {
        run(cpu, false, |a| load(a[0] as i32).map(|font| font.1));
    }

    fn directory(default: Option<&PathBuf>) -> Result<PathBuf, ipc::Error> {
        if let Some(path) = std::env::var_os("TOTK_SHARED_FONTS").filter(|s| !s.is_empty()) {
            return Ok(path.into());
        }
        if let Ok(exe) = std::env::current_exe() {
            if let Some(parent) = exe.parent() {
                let packaged = parent.join("shared-fonts");
                if packaged.join("0-standard.bfttf").is_file() {
                    return Ok(packaged);
                }
            }
        }
        default.cloned().ok_or(ipc::Error::Fatal(
            "nn::pl: shared font directory unavailable; configure TOTK_SHARED_FONTS",
        ))
    }

    fn load(font_type: i32) -> Result<(u64, u64), BootFault> {
        let shared = active::with_rest(|rest| rest.system.clone());
        let mut system = shared.lock().map_err(|_| BootFault::Poisoned {
            what: "system fonts",
        })?;
        let fault = |detail| BootFault::Ipc { detail };
        system.fonts.load_state(font_type).map_err(fault)?;
        let index = font_type as usize;
        let dir = directory(system.font_dir.as_ref()).map_err(fault)?;
        let size = system.fonts.size(&dir, font_type).map_err(fault)?;
        if let Some(address) = system.font_addresses[index] {
            return Ok((address, size));
        }
        let bytes = system.fonts.file(&dir, font_type).map_err(fault)?;
        let address = active::with_space(|space| {
            let address = space.kernel_alloc(bytes.len() as u64, 16)?;
            space.write(address, bytes)?;
            Ok(address.get() + 8)
        })
        .map_err(|detail| BootFault::Memory { detail })?;
        system.font_addresses[index] = Some(address);
        eprintln!(
            "pl: shared font {font_type}: {size} bytes from {}",
            dir.display()
        );
        Ok((address, size))
    }
}

macro_rules! entries {
    ($($name:literal => $function:path),* $(,)?) => {
        &[$(HostEntry { name: $name, function: $function }),*]
    };
}

pub(crate) static OVERRIDES: &[HostEntry] = entries![
    "_ZN2nn7account10InitializeEv" => account_calls::initialize,
    "_ZN2nn7account22TryOpenPreselectedUserEPNS0_10UserHandleE" => account_calls::open,
    "_ZN2nn7account9CloseUserERKNS0_10UserHandleE" => account_calls::close,
    "_ZN2nn7account9GetUserIdEPNS0_3UidERKNS0_10UserHandleE" => account_calls::user_id,
    "_ZN2nn7account17GetLastOpenedUserEPNS0_3UidE" => account_calls::last_opened,
    "_ZN2nn7account16GetUserExistenceEPbRKNS0_3UidE" => account_calls::exists,
    "_ZN2nn7account11GetNicknameEPNS0_8NicknameERKNS0_3UidE" => account_calls::nickname,
    "_ZN2nn2oe10InitializeEv" => oe::initialize,
    "_ZN2nn2oe18GetDesiredLanguageEv" => oe::language,
    "_ZN2nn2oe17GetDisplayVersionEPNS0_14DisplayVersionE" => oe::display_version,
    "_ZN2nn2oe27SetPerformanceConfigurationENS0_15PerformanceModeEi" => oe::performance_config,
    "_ZN2nn2oe15SetCpuBoostModeENS0_12CpuBoostModeE" => oe::cpu_boost,
    "_ZN2nn2oe16GetOperationModeEv" => oe::operation_mode,
    "_ZN2nn2oe18GetPerformanceModeEv" => oe::performance_mode,
    "_ZN2nn2oe20SetFocusHandlingModeENS0_17FocusHandlingModeE" => oe::focus_mode,
    "_ZN2nn2oe20GetCurrentFocusStateEv" => oe::focus,
    "_ZN2nn2oe28SetResumeNotificationEnabledEb" => oe::resume_enabled,
    "_ZN2nn2oe42SetOperationModeChangedNotificationEnabledEb" => oe::operation_enabled,
    "_ZN2nn2oe44SetPerformanceModeChangedNotificationEnabledEb" => oe::performance_enabled,
    "_ZN2nn2oe42SetGraphicsScaleChangedNotificationEnabledEb" => oe::graphics_enabled,
    "_ZN2nn2oe23GetCurrentGraphicsScaleEv" => oe::graphics_scale,
    "_ZN2nn6applet23GetPreviousProgramIndexEv" => oe::previous_program,
    "_ZN2nn6applet23GetAppletResourceUserIdEv" => oe::aruid,
    "_ZN2nn2am23GetAppletResourceUserIdEv" => oe::aruid,
    "_ZN2nn2oe21TryPopLaunchParameterEPmPvm" => oe::launch_parameter,
    "_ZN2nn2oe24GetExpectedVolumeBalanceEPfS1_" => oe::get_balance,
    "_ZN2nn2oe24SetExpectedVolumeBalanceEff" => oe::set_balance,
    "_ZN2nn2oe25GetProgramTotalActiveTimeEv" => oe::active_time,
    "_ZN2nn2oe38SetUserInactivityDetectionTimeExtendedEb" => oe::inactivity_extended,
    "_ZN2nn2oe44SetUserInactivityDetectionTimeExtendedUnsafeEb" => oe::inactivity_extended,
    "_ZN2nn2oe17FinishStartupLogoEv" => oe::finish_logo,
    "_ZN2nn2oe25TryPopNotificationMessageEPj" => oe::try_pop,
    "_ZN2nn2oe22PopNotificationMessageEv" => oe::pop,
    "_ZN2nn4time10InitializeEv" => time::initialize,
    "_ZN2nn4time8FinalizeEv" => time::finalize,
    "_ZN2nn4time13IsInitializedEv" => time::ready,
    "_ZN2nn4time23StandardUserSystemClock14GetCurrentTimeEPNS0_9PosixTimeE" => time::current,
    "_ZN2nn4time26StandardNetworkSystemClock14GetCurrentTimeEPNS0_9PosixTimeE" => time::current,
    "_ZN2nn4time19StandardSteadyClock3nowEv" => time::steady,
    "_ZN2nn4time37GetStandardSteadyClockCurrentTimespecEP8timespec" => time::steady_timespec,
    "_ZN2nn4time41GetStandardUserSystemClockCurrentTimespecEP8timespec" => time::system_timespec,
    "_ZN2nn4time43GetAdjustableUserSystemClockCurrentTimespecEP8timespec" => time::system_timespec,
    "_ZN2nn4time14ToCalendarTimeEPNS0_12CalendarTimeEPNS0_22CalendarAdditionalInfoERKNS0_9PosixTimeE" => time::to_calendar,
    "_ZN2nn4time19ToCalendarTimeInUtcERKNS0_9PosixTimeE" => time::to_calendar_utc,
    "_ZN2nn4time18ToPosixTimeFromUtcERKNS0_12CalendarTimeE" => time::to_posix_utc,
    "_ZN2nn4time13ClockSnapshotC1Ev" => time::snapshot_init,
    "_ZN2nn4time13ClockSnapshot29CreateWithStandardSystemClockEPS1_" => time::snapshot_create,
    "_ZN2nn4time20CalculateSpanBetweenEPNS_8TimeSpanERKNS0_13ClockSnapshotES5_" => time::span_between,
    "_ZN2nn4time48CalculateStandardUserSystemClockDifferenceByUserERKNS0_13ClockSnapshotES3_" => time::user_difference,
    "_ZN2nn4nifm10InitializeEv" => offline::initialize,
    "_ZN2nn4nifm18IsNetworkAvailableEv" => offline::unavailable,
    "_ZN2nn4nifm27SubmitNetworkRequestAndWaitEv" => offline::unavailable,
    "_ZN2nn4nifm20CancelNetworkRequestEv" => offline::unavailable,
    "_ZN2nn4nifm31HandleNetworkRequestErrorResultEv" => offline::unavailable,
    "_ZN2nn4nifm22GetCurrentProxySettingEPNS0_12ProxySettingE" => offline::proxy,
    "_ZN2nn2oe24SetAlbumImageOrientationENS_5album16ImageOrientationE" => app::album_orientation,
    "_ZN2nn2oe31EnterExitRequestHandlingSectionEv" => app::exit_section,
    "_ZN2nn2oe31LeaveExitRequestHandlingSectionEv" => app::exit_section,
    "_ZN2nn5prepo10PlayReport4SaveEv" => app::report_save,
    "_ZN2nn5prepo10PlayReport4SaveERKNS_7account3UidE" => app::report_save,
    "_ZN2nn5prepo28RequestImmediateTransmissionEv" => app::report_no_transmission,
    "_ZN2nn5prepo27AddInternetConnectionStatusEPNS0_10PlayReportEPKcS4_S4_" => app::report_no_transmission,
    "_ZN2nn3nfp10InitializeEv" => nfp::initialize,
    "_ZN2nn3nfp8FinalizeEv" => nfp::finalize,
    "_ZN2nn3nfp8GetStateEv" => nfp::get_state,
    "_ZN2nn3nfp11ListDevicesEPNS0_12DeviceHandleEPii" => nfp::list,
    "_ZN2nn3nfp29AttachAvailabilityChangeEventEPNS_2os15SystemEventTypeE" => nfp::availability,
    "_ZN2nn3nfp14GetDeviceStateERKNS0_12DeviceHandleE" => nfp::device_state,
    "_ZN2nn3nfp5MountERKNS0_12DeviceHandleENS0_9ModelTypeENS0_11MountTargetE" => nfp::no_device,
    "_ZN2nn3nfp9GetNpadIdEPjRKNS0_12DeviceHandleE" => nfp::no_device,
    "_ZN2nn3nfp19AttachActivateEventEPNS_2os15SystemEventTypeERKNS0_12DeviceHandleE" => nfp::no_device,
    "_ZN2nn3nfp21AttachDeactivateEventEPNS_2os15SystemEventTypeERKNS0_12DeviceHandleE" => nfp::no_device,
    "_ZN2nn3nfp14StartDetectionERKNS0_12DeviceHandleE" => nfp::no_device,
    "_ZN2nn3nfp13StopDetectionERKNS0_12DeviceHandleE" => nfp::no_device,
    "_ZN2nn3nfp10GetTagInfoEPNS0_7TagInfoERKNS0_12DeviceHandleE" => nfp::no_device,
    "_ZN2nn3nfp12GetModelInfoEPNS0_9ModelInfoERKNS0_12DeviceHandleE" => nfp::no_device,
    "_ZN2nn3err9ShowErrorENS_6ResultE" => app::show_error,
    "nndiagStartup" => app::diag_startup,
    "_ZN2nn3aoc10InitializeEv" => app::addon_initialize,
    "_ZN2nn3aoc17CountAddOnContentEv" => app::addon_count,
    "_ZN2nn3aoc16ListAddOnContentEPiii" => app::addon_list,
    "_ZN2nn3err26InitializeContextWriterApiEv" => app::error_context,
    "_ZN2nn4pctl10InitializeEv" => app::parental_initialize,
    "_ZN2nn4diag34InitializeApplicationAbortObserverEv" => app::abort_observer,
    "_ZN2nn2pl22GetSharedFontLoadStateENS0_14SharedFontTypeE" => fonts::load_state,
    "_ZN2nn2pl20GetSharedFontAddressENS0_14SharedFontTypeE" => fonts::address,
    "_ZN2nn2pl17GetSharedFontSizeENS0_14SharedFontTypeE" => fonts::size,
];
