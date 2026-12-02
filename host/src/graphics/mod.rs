//! NVN bootstrap and graphics SDK callbacks. The runtime mutex is released
//! before executing guest memory callbacks, which may reenter NVN.
mod access {
    //! Short frontend admission; yield a guest core only on real contention/waits.
    use super::{BootFault, State, active};
    use std::sync::{Mutex, TryLockError};

    pub(super) fn try_state<T>(
        graphics: &Mutex<State>,
        body: impl FnOnce(&mut State) -> Result<T, BootFault>,
    ) -> Result<Option<T>, BootFault> {
        match graphics.try_lock() {
            Ok(mut state) => {
                let result = body(&mut state);
                drop(state);
                result.map(Some)
            }
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Poisoned(_)) => Err(BootFault::Poisoned { what: "graphics" }),
        }
    }

    /// Bodies may access NVN x/v registers, but must not wait on the GPU, copy
    /// canonical results, call guest code or schedule. A wait's core-back/checkpoint
    /// always runs after the guard drops.
    pub(super) fn state<T>(
        cpu: &mut cpu::Cpu,
        body: impl FnOnce(&mut State, &mut cpu::Cpu) -> Result<T, BootFault>,
    ) -> Result<T, BootFault> {
        let graphics = active::with_rest(|rest| rest.graphics.clone());
        let mut body = Some(body);
        let result = try_state(&graphics, |s| {
            body.take().expect("state body executes once")(s, cpu)
        });
        if let Some(result) = result? {
            return Ok(result);
        }
        // wait_host owns the live CPU while polling. Only on contention, lend the
        // NVN callback an independent x/v payload, not an aliased &mut Cpu. Never
        // clone guest-jump, fiber, thread or native ownership links into it.
        let mut registers = cpu::Cpu::new();
        registers.x = cpu.x;
        registers.v = cpu.v;
        let workers = active::with_rest(|rest| rest.workers.clone());
        let result = workers.wait_host_once(cpu, || {
            // The core is away now. Wait for the short lock directly rather than
            // polling its availability; read-only lock holders need not notify.
            let mut state = graphics
                .lock()
                .map_err(|_| BootFault::Poisoned { what: "graphics" })?;
            let result = body.take().expect("state body executes once")(&mut state, &mut registers);
            drop(state);
            result
        });
        cpu.x = registers.x;
        cpu.v = registers.v;
        result
    }
}
mod bootstrap {
    //! Bind current target and live owners without enumerating retained history.
    use super::{BootFault, State, fault, native_backend, native_scene};
    use std::path::{Path, PathBuf};

    pub(super) fn initialize(
        guest: &mut native_backend::GuestDevice,
        cache: &Path,
    ) -> Result<PathBuf, BootFault> {
        let root = cache.join("native-source");
        guest
            .device
            .set_pipeline_cache_directory(&cache.join("vulkan-pipelines"))
            .map_err(fault)?;
        guest.shaders.initialize_live(&root, guest.device.caps())?;
        guest
            .commands
            .initialize_pipelines(&mut guest.shaders, &root);
        Ok(root)
    }

    impl State {
        pub(crate) fn open_renderer(
            &mut self,
            cache: &Path,
            scene: Option<crate::resolution::Scene>,
        ) -> Result<(), BootFault> {
            let mut guest = native_backend::lock_device(&self.device)?;
            let guest = &mut *guest;
            crate::presentation::observe_native_work(&guest.device)?;
            let root = initialize(guest, cache)?;
            if platform::replay_cache_only() {
                eprintln!(
                    "replay.cache_only active scope=native_guest compiler={}",
                    shader::native::compiler_identity()
                );
            }
            guest.shaders.start_shader_lead(&root, guest.device.caps());
            eprintln!(
                "nvn: pipeline preparation finished native=true compiler={}; live request owners ready, historical inventory owned offline; graphics_miss_receipts=true",
                shader::native::compiler_identity()
            );
            if let Some(scene) = scene {
                guest.scene = Some(native_scene::State::new(
                    &mut guest.device,
                    &scene.settings,
                    scene.input,
                )?);
                player::register_scene_consumer();
            }
            Ok(())
        }
    }
}
mod offline;
mod pipeline_work;
pub(crate) use offline::prepare as prepare_pipelines;
mod guest_commands;
mod guest_memory;
mod guest_shaders;
pub(crate) mod native_backend;
pub(crate) mod native_guard;
pub(crate) use native_backend::{admit_cpu_ranges, admit_cpu_write_ranges, admit_svc_cpu_ranges};
mod native_scene;
mod native_window;
mod progress {
    //! Progress signals select waiters; only locked admission grants work.
    use crate::native_threads::Wake;
    use std::sync::Arc;

    #[derive(Default)]
    pub(crate) struct Progress {
        pub(crate) guest: Arc<Wake>,
    }

    impl Progress {
        pub(crate) fn stop_guests(&self) {
            self.guest.notify_stop();
        }
    }
}
use access::state;
mod procs;
pub(crate) use guest_commands::Worker as NativeQueueWorker;
pub(crate) use guest_shaders::startup_shader_worker;
pub(crate) use native_backend::admit_host_cpu_ranges;
pub(crate) use progress::Progress;
mod sdk {
    use super::{fault, name, run, state};
    use crate::{active, fault::BootFault};

    pub(super) extern "C" fn bootstrap(cpu: *mut cpu::Cpu) {
        run(cpu, |cpu| lookup(cpu, cpu.x[0]));
    }
    pub(super) extern "C" fn get_proc(cpu: *mut cpu::Cpu) {
        run(cpu, |cpu| lookup(cpu, cpu.x[1]));
    }

    fn lookup(cpu: &mut cpu::Cpu, address: u64) -> Result<(), BootFault> {
        if address == 0 {
            cpu.x[0] = 0;
            return Ok(());
        }
        let mut bytes = [0; 128];
        let procedure = name(address, &mut bytes, cpu)?;
        cpu.x[0] = active::with_rest(|rest| rest.procedures.get(procedure).copied().unwrap_or(0));
        Ok(())
    }

    pub(super) extern "C" fn allocator(cpu: *mut cpu::Cpu) {
        run(cpu, |cpu| {
            state(cpu, |state, cpu| {
                state.nv.set_graphics_allocator(ipc::graphics::Allocator {
                    alloc: cpu.x[0],
                    free: cpu.x[1],
                    realloc: cpu.x[2],
                    user: cpu.x[3],
                });
                Ok(())
            })
        });
    }
    pub(super) extern "C" fn devtools(cpu: *mut cpu::Cpu) {
        run(cpu, |cpu| {
            state(cpu, |state, cpu| {
                state.nv.set_devtools_allocator(ipc::graphics::Allocator {
                    alloc: cpu.x[0],
                    free: cpu.x[1],
                    realloc: cpu.x[2],
                    user: cpu.x[3],
                });
                Ok(())
            })
        });
    }
    pub(super) extern "C" fn initialize(cpu: *mut cpu::Cpu) {
        run(cpu, |cpu| {
            state(cpu, |state, cpu| {
                state
                    .nv
                    .initialize_graphics(cpu.x[0], cpu.x[1])
                    .map_err(fault)
            })
        });
    }
    pub(super) extern "C" fn init_check(cpu: *mut cpu::Cpu) {
        run(cpu, |cpu| {
            state(cpu, |state, _| {
                state.nv.init_check();
                Ok(())
            })
        });
    }
}
mod table {
    use super::{sdk, vi};
    use host_cb::HostEntry;

    macro_rules! entries {
    ($($name:literal => $function:path),* $(,)?) => { &[$(HostEntry { name: $name, function: $function }),*] };
}

    pub(crate) static OVERRIDES: &[HostEntry] = entries![
        "_ZN2nv20SetGraphicsAllocatorEPFPvmmS0_EPFvS0_S0_EPFS0_S0_mS0_ES0_" => sdk::allocator,
        "_ZN2nv28SetGraphicsDevtoolsAllocatorEPFPvmmS0_EPFvS0_S0_EPFS0_S0_mS0_ES0_" => sdk::devtools,
        "_ZN2nv18InitializeGraphicsEPvm" => sdk::initialize,
        "_ZN2nv9InitCheckEv" => sdk::init_check,
        "_ZN2nn2vi10InitializeEv" => vi::initialize,
        "_ZN2nn2vi18OpenDefaultDisplayEPPNS0_7DisplayE" => vi::open_display,
        "_ZN2nn2vi11CreateLayerEPPNS0_5LayerEPNS0_7DisplayE" => vi::create_layer,
        "_ZN2nn2vi15GetNativeWindowEPPvPNS0_5LayerE" => vi::native_window,
        "_ZN2nn2vi20GetDisplayVsyncEventEPNS_2os15SystemEventTypeEPNS0_7DisplayE" => vi::vsync,
        "_ZN2nn2vi21QueryDisplayHdrStatusEPbPNS0_15HdrOutputFormatEPtPKNS0_7DisplayE" => vi::hdr_status,
        "_ZN2nn2vi25QueryDisplayHdrPaperWhiteEPtPKNS0_7DisplayE" => vi::paper_white,
        "_ZN2nn2vi24QueryDisplayVrrSupportedEPbPKNS0_7DisplayE" => vi::vrr,
        "_ZN2nn2vi23SetDisplayVrrCapabilityEPNS0_7DisplayEb" => vi::display_hint,
        "_ZN2nn2vi28SetLayerExtendedSwapIntervalEPNS0_5LayerEii" => vi::layer_hint,
        "_ZN2nn2vi30ClearLayerExtendedSwapIntervalEPNS0_5LayerE" => vi::layer_hint,
        "_ZN2nn2vi52SetLayerNextHdrExtendedContentLuminanceRangeMetadataEPNS0_5LayerEtt" => vi::layer_hint,
        "_ZN2nn2vi52SetLayerNextHdrStandardContentLuminanceRangeMetadataEPNS0_5LayerEtt" => vi::layer_hint,
        "nvnBootstrapLoader" => sdk::bootstrap,
    ];
}
mod vi;

use crate::{active, fault::BootFault};

pub(crate) use procs::{Procedures, register_procs};
pub(crate) use table::OVERRIDES;

pub(crate) struct State {
    device: native_backend::SharedDevice,
    pub(super) nv: ipc::graphics::Nv,
    pub(super) identities: Option<[u64; 3]>,
    pub(super) event_functions: Option<(u64, u64)>,
    pub(super) vsync: Option<crate::presentation::Vsync>,
    pub(super) vsync_address: Option<u64>,
}

impl State {
    pub(crate) fn new(cache: &std::path::Path) -> Result<Self, BootFault> {
        Ok(Self {
            device: native_backend::Owners::open(cache)?,
            nv: ipc::graphics::Nv::install(),
            identities: None,
            event_functions: None,
            vsync: None,
            vsync_address: None,
        })
    }

    pub(crate) fn native_device(&self) -> native_backend::SharedDevice {
        self.device.clone()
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
    let mut bytes = vec![0; size];
    active::read_guest(address, &mut bytes).map_err(|detail| BootFault::Memory { detail })?;
    Ok(bytes)
}

pub(super) fn write(address: u64, bytes: &[u8]) -> Result<(), BootFault> {
    active::write_guest(address, bytes).map_err(|detail| BootFault::Memory { detail })
}

fn name<'a>(
    address: u64,
    bytes: &'a mut [u8; 128],
    cpu: &mut cpu::Cpu,
) -> Result<&'a str, BootFault> {
    let mut offset = 0;
    while offset < bytes.len() {
        let Some(position) = address.checked_add(offset as u64) else {
            break;
        };
        // Read only the reached page. The procedure lookup owns no SDK state
        // while visibility is published, and never observes a page beyond NUL.
        let page_left = memory::PAGE_SIZE - (position % memory::PAGE_SIZE);
        let end = (offset + page_left as usize).min(bytes.len());
        admit_cpu_ranges(cpu, &[(position, (end - offset) as u64)])?;
        let chunk = &mut bytes[offset..end];
        active::with_space(|space| space.read(memory::GuestAddr::new(position), chunk))
            .map_err(|detail| BootFault::Memory { detail })?;
        if let Some(nul) = chunk.iter().position(|byte| *byte == 0) {
            return std::str::from_utf8(&bytes[..offset + nul]).map_err(fault);
        }
        offset = end;
    }
    Err(fault("unterminated NVN procedure name"))
}
