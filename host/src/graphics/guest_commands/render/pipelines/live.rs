//! Drive exact first-use graphics creates without borrowing guest/device state.
use super::*;
use crate::native_threads::Wake;
use nvn::{GraphicsJob, GraphicsStage};
use platform::memory::{DriverAdmission, DriverAdmissionRequest, DriverKind};
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
};

const MAX_WORKERS: usize = 4;

#[derive(Default)]
pub(super) struct Compiler {
    wake: Option<Arc<Wake>>,
    pool: Option<Pool>,
    restored: usize,
    queued: usize,
}

impl Compiler {
    pub fn bind_wake(&mut self, wake: Arc<Wake>) {
        self.wake = Some(wake);
    }

    pub fn start(
        &mut self,
        key: &Key,
        device: &PipelineCompiler,
        executable: Executable<'_>,
        remember: impl FnOnce() -> Result<(), BootFault>,
    ) -> Result<Installed, BootFault> {
        let ((pipeline, mut job), effects) = key
            .prepare(device.caps(), executable, |recipe, shaders| {
                let stages = executable
                    .artifacts
                    .into_iter()
                    .flatten()
                    .zip(shaders)
                    .map(|(a, s)| GraphicsStage::new(Words(Arc::clone(a)), s))
                    .collect();
                device
                    .defer_graphics(
                        recipe,
                        stages,
                        &key.descriptors,
                        key.fixed.samples,
                        key.fixed.rate.op,
                    )
                    .map_err(InstallError::Device)
            })
            .map_err(InstallError::boot)?;
        remember()?;
        let pso = pipeline.identity();
        if platform::frame_trace::event_enabled("nvn_graphics_pso") {
            use std::hash::{DefaultHasher, Hash, Hasher};
            let mut hash = DefaultHasher::new();
            key.hash(&mut hash);
            platform::frame_trace::event(
                "nvn_graphics_pso",
                format_args!(
                    "phase=request pso={pso} key={:016x} words={}",
                    hash.finish(),
                    job.words()
                ),
            );
        }
        let probe = job.try_cached();
        platform::frame_trace::event(
            "nvn_graphics_pso",
            format_args!(
                "phase=cache_probe pso={pso} supported={} result={probe:?}",
                device.caps().pipeline_cache_control,
            ),
        );
        match probe {
            Ok(true) => {
                self.restored += 1;
                if self.restored.is_power_of_two() {
                    eprintln!("nvn: live graphics cache-only installs={}", self.restored);
                }
            }
            Err(error) => job.reject(error),
            Ok(false) => {
                if self.pool.is_none() {
                    let wake = self
                        .wake
                        .as_ref()
                        .ok_or_else(|| fault("missing graphics compiler wake"))?;
                    self.pool = Some(Pool::start(wake)?);
                }
                self.pool
                    .as_ref()
                    .unwrap()
                    .send
                    .as_ref()
                    .unwrap()
                    .send(job)
                    .map_err(|_| fault("live graphics compiler stopped"))?;
                self.queued += 1;
                if self.queued.is_power_of_two() {
                    eprintln!("nvn: live graphics cold requests queued={}", self.queued);
                }
            }
        }
        Ok(Installed {
            pipeline,
            effects,
            prepared: false,
        })
    }
}

struct Words(Arc<n::Artifact>);
impl AsRef<[u32]> for Words {
    fn as_ref(&self) -> &[u32] {
        &self.0.spirv
    }
}
type Work = GraphicsJob<Words>;

struct Pool {
    send: Option<mpsc::Sender<Work>>,
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
}

impl Pool {
    fn start(wake: &Arc<Wake>) -> Result<Self, BootFault> {
        let (send, recv) = mpsc::channel::<Work>();
        let recv = Arc::new(Mutex::new(recv));
        let mut pool = Self {
            send: Some(send),
            stop: Arc::new(AtomicBool::new(false)),
            threads: Vec::new(),
        };
        let workers = guest_shaders::startup_workers(MAX_WORKERS);
        for i in 0..workers {
            let recv = recv.clone();
            let stop = pool.stop.clone();
            let wake = wake.clone();
            pool.threads.push(
                thread::Builder::new()
                    .name(format!("nvn-gfx-psos-{i}"))
                    .spawn(move || {
                        while !stop.load(Ordering::Acquire) {
                            let Ok(job) = recv.lock().unwrap_or_else(|e| e.into_inner()).recv()
                            else {
                                break;
                            };
                            let _ = catch_unwind(AssertUnwindSafe(|| compile(job, workers, &stop)));
                            wake.notify();
                        }
                    })
                    .map_err(fault)?,
            );
        }
        Ok(pool)
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        drop(self.send.take());
        for worker in self.threads.drain(..) {
            if worker.join().is_err() {
                eprintln!("nvn: live graphics compiler worker join failed");
            }
        }
    }
}

fn compile(job: Work, ceiling: usize, stop: &AtomicBool) {
    let pso = job.pipeline_identity();
    platform::frame_trace::event(
        "nvn_graphics_pso",
        format_args!("phase=admission pso={pso}",),
    );
    let mut request =
        DriverAdmissionRequest::for_pipeline(job.words(), DriverKind::Graphics, ceiling, true);
    let permit = loop {
        match request.poll(stop) {
            Ok(DriverAdmission::Granted(permit)) => break Ok(permit),
            Ok(DriverAdmission::Waiting(wait)) if wait.active == 0 && wait.ordered => {
                break Err(nvn::Error::DriverAdmission(format!(
                    "live graphics PSO cannot fit after active driver work drained: available={} required={}",
                    wait.available_bytes,
                    wait.required_bytes(),
                )));
            }
            Ok(DriverAdmission::Waiting(_)) => {
                if let Err(error) = request.wait_for_change(stop) {
                    break Err(nvn::Error::DriverAdmission(error.to_string()));
                }
            }
            Err(error) => break Err(nvn::Error::DriverAdmission(error.to_string())),
        }
    };
    match permit {
        Ok(mut permit) => {
            platform::frame_trace::event(
                "nvn_graphics_pso",
                format_args!("phase=driver_start pso={pso}",),
            );
            let ready = job.compile();
            platform::frame_trace::event(
                "nvn_graphics_pso",
                format_args!("phase=published pso={pso} success={ready}",),
            );
            if ready {
                permit.driver_completed();
            }
        }
        Err(error) => {
            job.reject(error);
            platform::frame_trace::event(
                "nvn_graphics_pso",
                format_args!("phase=admission_failed pso={pso}",),
            );
        }
    }
}
