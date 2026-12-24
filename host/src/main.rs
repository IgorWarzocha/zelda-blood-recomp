#![recursion_limit = "256"]
// Complete Send/Sync proofs through the retained native resource/schema graph.
//! Host entry for a prepared ExeFS, its RomFS, and FSR 4.1.2 SDK files.
//!
//! The lifter assigns bases. `rt-module` relocates and seals `main`, `subsdk0`,
//! and `sdk`. A matching native guest library executes against Rust-owned
//! memory, scheduling, services and graphics. Unsupported operations stop.

#![deny(unsafe_code)]

#[allow(unsafe_code)]
mod active;
mod args;
mod boot;
mod enter;
mod error;
mod fault;
#[allow(unsafe_code)]
mod fs_calls;
#[allow(unsafe_code)]
mod graphics;
mod loader;
#[allow(unsafe_code)]
mod media_calls;
#[allow(unsafe_code)]
mod native;
#[allow(unsafe_code)]
mod native_fibers;
mod native_threads;
#[allow(unsafe_code)]
mod network_calls;
mod presentation;
mod resolution;
#[allow(unsafe_code)]
mod svc;
#[allow(unsafe_code)]
mod system_calls;

pub(crate) use boot::{bindings, callbacks, profile_owner, report, schedule, ticks};
pub(crate) use loader::{content, ctors, exefs, map, native_load, npdm, place, plan};
pub(crate) use svc::{ipc_svc, memory_svc, query_svc};

use std::io::{self, Write};
use std::path::Path;
use std::process::ExitCode;
use std::sync::{Arc, Mutex};

use error::Error;

#[allow(unsafe_code)]
fn verify_jemalloc() {
    #[link(name = "jemalloc")]
    unsafe extern "C" {
        fn mallctl(
            name: *const std::ffi::c_char,
            oldp: *mut std::ffi::c_void,
            oldlenp: *mut usize,
            newp: *mut std::ffi::c_void,
            newlen: usize,
        ) -> std::ffi::c_int;
    }
    let mut ver: *const std::ffi::c_char = std::ptr::null();
    let mut len = std::mem::size_of::<*const std::ffi::c_char>();
    // SAFETY: `mallctl("version", ...)` reads a static NUL-terminated string pointer.
    let rc = unsafe {
        mallctl(
            c"version".as_ptr(),
            (&mut ver as *mut *const std::ffi::c_char).cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc == 0 && !ver.is_null() {
        let _ = unsafe { std::ffi::CStr::from_ptr(ver) };
    }
}

#[allow(unsafe_code)]
fn configure_driver() {
    // SAFETY: process entry, before this process starts a thread or reads the
    // environment for the Vulkan loader. A value already set by the user, or
    // inherited from the parent, is left unchanged.
    unsafe { vk::configure_driver() }
}

fn main() -> ExitCode {
    verify_jemalloc();
    let _blood_abi = blood_ffi::abi_version();
    configure_driver();
    if let Some(status) = graphics::startup_shader_worker() {
        return status;
    }
    if let Some(status) = shader_prep::startup_worker() {
        return status;
    }
    match args::parse(std::env::args_os().skip(1)) {
        Ok(args::Command::CompilerId) => {
            println!("{}", shader::native::compiler_identity());
            ExitCode::SUCCESS
        }
        Ok(args::Command::CheckDriverDomains(profile, keys)) => {
            let directory = profile.join("shader-cache/vulkan-pipelines");
            match vk::graphics::DeviceArtifacts::check_domains(&directory, &keys) {
                Ok(true) => ExitCode::SUCCESS,
                Ok(false) => ExitCode::from(2),
                Err(error) => {
                    eprintln!("driver receipt check: {error}");
                    ExitCode::FAILURE
                }
            }
        }
        Ok(args::Command::Help) => {
            print!("{}", args::USAGE);
            ExitCode::SUCCESS
        }
        Ok(args::Command::PreparationUi(directory)) => match player::preparation::run(&directory) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("preparation UI: {error}");
                ExitCode::from(1)
            }
        },
        Ok(args::Command::PreparePipelines {
            profile,
            cancel,
            input,
        }) => match graphics::prepare_pipelines(&profile, cancel, &input) {
            Ok(true) => ExitCode::SUCCESS,
            Ok(false) => ExitCode::from(2),
            Err(error) => {
                eprintln!("offline pipeline preparation: {error}");
                ExitCode::from(1)
            }
        },
        Ok(args::Command::Launch {
            exefs,
            romfs,
            fsr,
            native,
            profile,
        }) => match run(&exefs, &romfs, &fsr, &native, &profile) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("host: {err}");
                if matches!(err, Error::Boot(fault::BootFault::RunLimit { .. })) {
                    ExitCode::from(124)
                } else {
                    ExitCode::from(1)
                }
            }
        },
        Err(Error::Usage) => {
            eprint!("{}", args::USAGE);
            ExitCode::from(2)
        }
        Err(err) => {
            eprintln!("host: {err}");
            ExitCode::from(1)
        }
    }
}

fn run(
    exefs: &Path,
    romfs: &Path,
    fsr_assets: &Path,
    native: &Path,
    profile: &Path,
) -> Result<(), Error> {
    let _profile = profile_owner::Lease::acquire(profile).map_err(Error::Boot)?;
    if let Err(error) = platform::time::precise_timers() {
        eprintln!("host: precise timer slack unavailable: {error}; OS timer coalescing retained");
    }
    let modules = exefs::prepared(exefs)?;
    npdm::check(exefs)?;
    let layout = place::layout(&modules)?;
    let mut native = native_load::open(native, &layout, profile)?;
    let resolution::Configuration {
        settings,
        scene,
        parameters,
    } = resolution::configure(&mut native, profile, fsr_assets)?;
    presentation::install(settings, profile, fsr_assets).map_err(Error::Boot)?;
    let audio = audio::host::Host::uninitialized().init().map_err(|error| {
        Error::Boot(fault::BootFault::Media {
            detail: error.to_string(),
        })
    })?;
    if !audio.ready() {
        return Err(Error::Boot(fault::BootFault::Media {
            detail: "SDL audio initialization failed".into(),
        }));
    }
    let ready = content::Ready::open(romfs, fsr_assets, profile)?;
    let mut out = io::stdout().lock();
    writeln!(
        out,
        "romfs {} files from {}",
        ready.rom_files(),
        romfs.display()
    )
    .map_err(|err| Error::Report(err.to_string()))?;
    writeln!(
        out,
        "profile {} (FSR assets {})",
        profile.display(),
        ready.fsr_assets.display()
    )
    .map_err(|err| Error::Report(err.to_string()))?;
    out.flush().map_err(|err| Error::Report(err.to_string()))?;
    drop(out);
    let space = map::reserve(&layout)?;
    let native = Arc::new(native);
    let mut entries = Vec::new();
    entries.extend_from_slice(fs_calls::OVERRIDES);
    entries.extend_from_slice(media_calls::OVERRIDES);
    entries.extend_from_slice(media_calls::VIDEO_OVERRIDES);
    entries.extend_from_slice(system_calls::OVERRIDES);
    entries.extend_from_slice(graphics::OVERRIDES);
    entries.extend_from_slice(native_fibers::OVERRIDES);
    entries.extend_from_slice(network_calls::OVERRIDES);
    let bindings = bindings::Bindings::new(&entries).map_err(Error::Boot)?;
    let _window = input::GameWindow::open();
    let mut graphics = graphics::State::new(&profile.join("shader-cache")).map_err(Error::Boot)?;
    let procedures = graphics::register_procs(&bindings.registry).map_err(Error::Boot)?;
    presentation::bind_system(ready.system.clone()).map_err(Error::Boot)?;
    graphics
        .open_renderer(&profile.join("shader-cache"), scene)
        .map_err(Error::Boot)?;
    player::validate_consumer().map_err(|error| {
        Error::Boot(fault::BootFault::Media {
            detail: error.to_string(),
        })
    })?;
    let graphics = Arc::new(Mutex::new(graphics));
    let patches: Vec<_> = native
        .image_patches()
        .iter()
        .map(|patch| rt_module::ImagePatch {
            address: patch.address,
            original: patch.original,
            replacement: patch.replacement,
        })
        .collect();
    let (loaded, symbols) =
        rt_module::load_patched_symbols(exefs, &layout, bindings.relocations(), &patches)?;
    eprintln!("host: {} generated image patches validated", patches.len());
    ready
        .system
        .lock()
        .map_err(|_| Error::Boot(fault::BootFault::Poisoned { what: "system" }))?
        .set_symbols(&symbols);
    graphics
        .lock()
        .map_err(|_| Error::Boot(fault::BootFault::Poisoned { what: "graphics" }))?
        .set_symbols(&symbols)
        .map_err(Error::Boot)?;
    bindings.registry.mark_modules_loaded();
    let mut progress = report::Progress::default();
    let process = enter::Process {
        // Guest temporary storage is cleared at startup; host evidence is not.
        incident_dir: profile.join("incidents"),
        space,
        content: ready,
        native,
        bindings,
        graphics,
        procedures,
        media: media_calls::State::with_symbols(&symbols).map_err(Error::Boot)?,
        network: Arc::new(network_calls::State::with_symbols(&symbols).map_err(Error::Boot)?),
    };
    eprintln!(
        "nvn: guest startup native=true compiler={}; preparation=uncovered graphics_miss_receipts=true",
        shader::native::compiler_identity()
    );
    let result = boot::run(&loaded, &symbols, process, &mut progress, parameters);
    shader::native::Source::report_analysis_progress();
    report::write(&mut io::stdout(), exefs, &loaded, &progress)?;
    result
}
