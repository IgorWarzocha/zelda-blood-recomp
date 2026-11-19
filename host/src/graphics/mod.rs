//! NVN bootstrap and graphics SDK callbacks. The runtime mutex is released
//! before executing guest memory callbacks, which may reenter NVN.
mod access;
mod guest_commands;
mod guest_memory;
mod guest_shaders;
mod invoke;
pub(crate) mod native_backend;
pub(crate) mod native_guard;
mod native_scene;
mod native_window;
mod preparation;
mod progress;
mod visibility;
use access::{state, try_state, wait_on, wait_until};
mod procs;
mod worker;
pub(crate) use guest_commands::Worker as NativeQueueWorker;
pub(crate) use guest_shaders::startup_shader_worker;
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

pub(crate) use native_backend::Selection;

pub(crate) type Procedures = BTreeMap<&'static str, u64>;

enum Backend {
    Native(native_backend::SharedDevice),
    Legacy(Box<nvn_old::native::Runtime>),
}

#[derive(Clone)]
pub(crate) struct LegacyCpu {
    pub(crate) api: nvn_old::native::CpuApi,
    pub(crate) reservations: nvn_old::CpuAccessReservations,
}

pub(crate) struct State {
    backend: Backend,
    pub(super) nv: ipc::graphics::Nv,
    pub(super) identities: Option<[u64; 3]>,
    pub(super) event_functions: Option<(u64, u64)>,
    pub(super) vsync: Option<crate::presentation::Vsync>,
    pub(super) vsync_address: Option<u64>,
}

impl State {
    pub(crate) fn new(
        selection: Selection,
        space: Arc<Mutex<memory::AddressSpace>>,
        cache: &std::path::Path,
    ) -> Result<Self, BootFault> {
        let backend = match selection {
            Selection::Native => Backend::Native(Arc::new(Mutex::new(
                native_backend::GuestDevice::open(cache)?,
            ))),
            Selection::Legacy => Backend::Legacy(Box::new(nvn_old::native::Runtime::new(space))),
        };
        Ok(Self {
            backend,
            nv: ipc::graphics::Nv::install(),
            identities: None,
            event_functions: None,
            vsync: None,
            vsync_address: None,
        })
    }

    pub(crate) fn legacy_cpu(&self) -> Option<LegacyCpu> {
        match &self.backend {
            Backend::Legacy(runtime) => Some(LegacyCpu {
                api: runtime.cpu_api(),
                reservations: runtime.cpu_access_reservations(),
            }),
            Backend::Native(_) => None,
        }
    }

    pub(crate) fn native_device(&self) -> Option<native_backend::SharedDevice> {
        match &self.backend {
            Backend::Native(device) => Some(device.clone()),
            Backend::Legacy(_) => None,
        }
    }

    // These callers are the registered legacy SDK callbacks and workers,
    // which are installed only alongside a legacy runtime.
    fn legacy(&mut self) -> &mut nvn_old::native::Runtime {
        match &mut self.backend {
            Backend::Legacy(runtime) => runtime,
            Backend::Native(_) => unreachable!("legacy graphics owner on native backend"),
        }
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

    pub(crate) fn open_renderer(
        &mut self,
        cache: &std::path::Path,
        scene: Option<crate::resolution::Scene>,
    ) -> Result<(), BootFault> {
        let runtime = match &mut self.backend {
            Backend::Native(device) => {
                let mut guest = device.lock().map_err(|_| BootFault::Poisoned {
                    what: "native NVN device",
                })?;
                let guest = &mut *guest;
                let root = cache.join("native-source");
                guest
                    .device
                    .set_pipeline_cache_directory(&cache.join("vulkan-pipelines"))
                    .map_err(fault)?;
                let mut preparation = native_window::preparation()?;
                let renderer = &mut guest.renderer;
                eprintln!(
                    "nvn: pipeline preparation PREPARING; vk::GameRenderer, retained NVN lists"
                );
                guest.shaders.prepare_startup(
                    &mut guest.device,
                    &root,
                    |_, phase, done, total| {
                        preparation
                            .show(renderer, phase, done, total)
                            .map_err(fault)
                    },
                )?;
                guest.commands.prepare_graphics_startup(
                    &mut guest.shaders,
                    &mut guest.device,
                    &root,
                    |_, done, total| {
                        preparation
                            .show(renderer, "Known graphics pipelines", done, total)
                            .map_err(fault)
                    },
                )?;
                guest.shaders.prepare_graphics_inventory(
                    &mut guest.device,
                    &root,
                    |_, done, total| {
                        preparation
                            .show(renderer, "Known graphics shaders", done, total)
                            .map_err(fault)
                    },
                )?;
                preparation.finish(renderer).map_err(fault)?;
                eprintln!(
                    "nvn: pipeline preparation finished native=true compiler={}; known executable products only",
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
                return Ok(());
            }
            Backend::Legacy(runtime) => runtime,
        };
        eprintln!("graphics: guest NVN backend = nvn-old");
        runtime.set_present_hooks(crate::presentation::before, crate::presentation::after);
        runtime
            .set_counter_clock(crate::ticks::now, crate::ticks::HZ)
            .map_err(fault)?;
        let window = input::window::GameWindow::attached();
        let extensions = window.instance_extensions();
        if extensions.is_empty() {
            return Err(fault("SDL game window is not available"));
        }
        runtime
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
            .map_err(fault)?;
        let fsr_enabled = scene.is_some();
        runtime
            .configure_scene(scene.map(|scene| scene.settings))
            .map_err(fault)?;
        if fsr_enabled {
            player::register_scene_consumer();
        }
        Ok(())
    }
}

pub(crate) fn register_procs(
    registry: &host_cb::HostRegistry,
    selection: Selection,
) -> Result<Procedures, BootFault> {
    let mut table = BTreeMap::new();
    let groups = match selection {
        Selection::Native => procs::NATIVE_GROUPS,
        Selection::Legacy => procs::PROCEDURE_GROUPS,
    };
    for &(name, function) in groups.iter().flat_map(|group| group.iter()) {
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

fn name(address: u64, bytes: &mut [u8; 128]) -> Result<&str, BootFault> {
    let len = active::with_space(|space| {
        let mut offset = 0;
        while offset < bytes.len() {
            let Some(position) = address.checked_add(offset as u64) else {
                return Ok(None);
            };
            // Do not check the next page unless the string actually crosses
            // it. Within a page, the same mapping and permissions apply.
            let page_left = memory::PAGE_SIZE - (position % memory::PAGE_SIZE);
            let end = (offset + page_left as usize).min(bytes.len());
            let chunk = &mut bytes[offset..end];
            space.read(memory::GuestAddr::new(position), chunk)?;
            if let Some(nul) = chunk.iter().position(|byte| *byte == 0) {
                return Ok(Some(offset + nul));
            }
            offset = end;
        }
        Ok(None)
    })
    .map_err(|detail| BootFault::Memory { detail })?
    .ok_or_else(|| fault("unterminated NVN procedure name"))?;
    std::str::from_utf8(&bytes[..len]).map_err(fault)
}
