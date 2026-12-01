//! Call `nn::init::Start` on the scheduled main thread.
//!
//! Start receives the main-thread handle, a null argument region, and the three
//! rtld callbacks. Its second callback runs `DT_INIT`. Start then calls
//! `nnMain`. A return from Start is the guest leaving main.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use crate::active::{self, Boot, Rest};
use crate::fault::BootFault;
use crate::map::SharedSpace;
use crate::plan::Plan;
use crate::schedule::Scheduled;

/// What the call did before Start returned or entry stopped.
pub struct Outcome {
    pub inits_done: bool,
    pub nnmain_entered: bool,
    pub result: Result<(), BootFault>,
}

pub(crate) struct Process {
    pub incident_dir: PathBuf,
    pub space: SharedSpace,
    pub content: crate::content::Ready,
    pub native: Arc<compiled_guest::NativeGuest>,
    pub bindings: crate::bindings::Bindings,
    pub graphics: Arc<Mutex<crate::graphics::State>>,
    pub procedures: crate::graphics::Procedures,
    pub media: crate::media_calls::State,
    pub network: Arc<crate::network_calls::State>,
}

/// Keep all process owners alive until native workers have stopped and joined.
pub fn enter(scheduled: Scheduled, plan: Plan, process: Process) -> Result<Outcome, BootFault> {
    let Process {
        incident_dir,
        space,
        content,
        native,
        bindings,
        graphics,
        procedures,
        media,
        network,
    } = process;
    let crate::bindings::Bindings { registry, rtld, .. } = bindings;
    registry.seal().map_err(BootFault::Host)?;
    let overrides = Arc::new(registry.addresses());
    let Scheduled {
        kernel,
        main,
        handle,
        mut cpu,
    } = scheduled;
    let workers = crate::native_threads::Workers::new()?;
    let stop = Arc::downgrade(&workers);
    let _close = input::GameWindow::attached().subscribe_close(move || {
        if let Some(workers) = stop.upgrade() {
            workers.shutdown();
        }
    });
    let native_graphics = {
        let state = graphics
            .lock()
            .map_err(|_| BootFault::Poisoned { what: "graphics" })?;
        state.native_device()
    };
    let mut ipc = ipc::SessionStore::new();
    ipc.register_runtime_services()
        .map_err(|detail| BootFault::Ipc { detail })?;
    let signal = workers.notifier();
    let close = workers.notifier();
    let signal: ipc::media::audio_runtime::Signal = Arc::new(move |id| signal.signal(id));
    let close: ipc::media::audio_runtime::Close = Arc::new(move |handle| close.close(handle));
    let audio_space = space.clone();
    let audio_native = native_graphics.clone();
    let audio_visibility: audio::CpuVisibility = Arc::new(move |ranges, writes| {
        crate::graphics::admit_host_cpu_ranges(&audio_space, &audio_native, ranges, writes).map_err(
            |error| {
                eprintln!("audio: CPU visibility publication failed: {error}");
                audio::Error::Rejected("audio CPU visibility publication failed")
            },
        )
    });
    ipc::media::audio_runtime::register(
        &mut ipc,
        space.clone(),
        signal.clone(),
        close.clone(),
        audio_visibility,
    )
    .map_err(|detail| BootFault::Ipc { detail })?;
    ipc::media::audio_input::register(&mut ipc, space.clone(), signal, close)
        .map_err(|detail| BootFault::Ipc { detail })?;
    let page_broker =
        crate::graphics::native_guard::start_native(space.clone(), native_graphics.clone())?;
    let native_queue = crate::graphics::NativeQueueWorker::start(
        native_graphics.clone(),
        space.clone(),
        workers.failure.clone(),
        workers.graphics_progress().clone(),
    )?;
    let cpu_guard = space
        .lock()
        .ok()
        .and_then(|memory| memory.cpu_guard());
    let mut boot = Boot {
        registry: Arc::new(registry),
        rest: Rest {
            space,
            cpu_guard,
            kernel: Arc::new(Mutex::new(kernel)),
            thread: main,
            modules: plan.modules,
            start: plan.start,
            nnmain: plan.nnmain,
            error: None,
            inits_done: false,
            nnmain_entered: false,
            ipc: Arc::new(Mutex::new(ipc)),
            files: content.files,
            system: content.system,
            media: Arc::new(Mutex::new(media)),
            network,
            graphics,
            procedures: Arc::new(procedures),
            native_graphics,
            fibers: Arc::new(Mutex::new(crate::native_fibers::State::default())),
            native,
            overrides,
            workers: workers.clone(),
            dispatch_lease: None,
        },
    };
    let start = boot.rest.start;
    let _guard = active::install(&mut boot);
    let preparation = crate::graphics::native_backend::SubmissionWorker::start()?;
    let call = crate::native::call(
        &mut cpu,
        start,
        &[u64::from(handle), 0, rtld.ready, rtld.inits, rtld.finis],
    );
    let shutdown = std::time::Instant::now();
    eprintln!("host.shutdown phase=guest-main-returned");
    let joined = workers.join();
    eprintln!(
        "host.shutdown phase=guest-workers-joined elapsed_ms={}",
        shutdown.elapsed().as_millis(),
    );
    // No native instruction can fault after main and workers return. Freeze
    // unused preparation, then let the issuer leave its current pump with the
    // original pipelines and recording workers still alive. Missing originals
    // are polled, never completed by shutdown. Only then cancel unissued work.
    preparation.freeze();
    drop(native_queue);
    eprintln!(
        "host.shutdown phase=issuer-joined elapsed_ms={}",
        shutdown.elapsed().as_millis(),
    );
    preparation.cancel_and_join();
    let mapped_uploads = boot.rest.native_graphics.drain_mapped_uploads();
    eprintln!(
        "host.shutdown phase=preparation-drained elapsed_ms={}",
        shutdown.elapsed().as_millis(),
    );
    drop(page_broker);
    // Service destruction joins audio producers. Keep the kernel alive, but
    // hold neither its lock nor the session-store lock across those joins.
    let (services, ipc_poisoned) = {
        let (mut ipc, poisoned) = match boot.rest.ipc.lock() {
            Ok(ipc) => (ipc, false),
            Err(error) => (error.into_inner(), true),
        };
        (std::mem::take(&mut *ipc), poisoned)
    };
    drop(services);
    let result = match workers
        .failure_result()
        .err()
        .or_else(|| joined.err())
        .or_else(|| ipc_poisoned.then_some(BootFault::Poisoned { what: "IPC" }))
        .or_else(|| call.err())
    {
        Some(BootFault::Stopped {
            stop: kernel::Stop::Process(0),
            ..
        }) => mapped_uploads,
        Some(error) => Err(error),
        None => Err(BootFault::StartReturned),
    };
    if let Err(error) = &result {
        match workers.write_incident(&incident_dir, error, &boot.rest.kernel) {
            Ok(path) => eprintln!("host: runtime incident saved to {}", path.display()),
            Err(detail) => eprintln!("host: runtime incident could not be saved: {detail}"),
        }
    }
    Ok(Outcome {
        inits_done: boot.rest.inits_done,
        nnmain_entered: boot.rest.nnmain_entered,
        result,
    })
}

pub(crate) fn call_guest(cpu: &mut cpu::Cpu, address: u64, args: &[u64]) -> Result<(), BootFault> {
    crate::native::call(cpu, address, args).map(|_| ())
}
