//! NVN bootstrap and graphics SDK callbacks. The runtime mutex is released
//! before executing guest memory callbacks, which may reenter NVN.
mod access;
mod guest_commands;
mod guest_memory;
mod guest_shaders;
pub(crate) mod native_backend;
pub(crate) mod native_guard;
pub(crate) use native_backend::{admit_cpu_ranges, admit_cpu_write_ranges, admit_svc_cpu_ranges};
mod native_scene;
mod native_window;
mod progress;
use access::state;
mod procs;
pub(crate) use guest_commands::Worker as NativeQueueWorker;
pub(crate) use guest_shaders::startup_shader_worker;
pub(crate) use native_backend::admit_host_cpu_ranges;
pub(crate) use progress::Progress;
mod sdk;
mod table;
mod vi;

use crate::{active, fault::BootFault};
use std::collections::BTreeMap;

pub(crate) use table::OVERRIDES;

pub(crate) type Procedures = BTreeMap<&'static str, u64>;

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

    pub(crate) fn open_renderer(
        &mut self,
        cache: &std::path::Path,
        scene: Option<crate::resolution::Scene>,
    ) -> Result<(), BootFault> {
        let mut guest = native_backend::lock_device(&self.device)?;
        let guest = &mut *guest;
        crate::presentation::observe_native_work(&guest.device)?;
        let root = cache.join("native-source");
        guest
            .device
            .set_pipeline_cache_directory(&cache.join("vulkan-pipelines"))
            .map_err(fault)?;
        let mut preparation = native_window::Screen::new();
        let renderer = &mut guest.renderer;
        eprintln!("nvn: pipeline preparation PREPARING; vk::GameRenderer, retained NVN lists");
        guest
            .shaders
            .prepare_startup(&mut guest.device, &root, |_, phase, done, total| {
                preparation
                    .show(renderer, phase, done, total)
                    .map_err(fault)
            })?;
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
        guest
            .shaders
            .start_graphics_inventory(&guest.device, &root)?;
        preparation.finish(renderer).map_err(fault)?;
        eprintln!(
            "nvn: pipeline preparation finished native=true compiler={}; known executable products ready, stage inventory continues in background",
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

pub(crate) fn register_procs(registry: &host_cb::HostRegistry) -> Result<Procedures, BootFault> {
    let mut table = BTreeMap::new();
    for &(name, function) in procs::GROUPS.iter().flat_map(|group| group.iter()) {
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
