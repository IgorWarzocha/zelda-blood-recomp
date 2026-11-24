//! One physical driver cohort owns exact live compute and graphics requests.
//! Historical inventory never enters this queue.
mod admission;
pub(in crate::graphics) use admission::Demand;

use super::{BootFault, fault};
use crate::native_threads::Wake;
use platform::memory::DriverKind;
use shader::native as n;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

#[derive(Clone, Default)]
pub(in crate::graphics) struct DriverWork(Arc<Owner>);

#[derive(Default)]
struct Owner {
    wake: Option<Arc<Wake>>,
    pool: Mutex<Option<admission::Pool>>,
    stopped: AtomicBool,
    demand: Demand,
    restored: [AtomicUsize; 2],
    queued: [AtomicUsize; 2],
}

impl DriverWork {
    pub fn new(wake: Arc<Wake>) -> Self {
        Self(Arc::new(Owner {
            wake: Some(wake),
            ..Default::default()
        }))
    }

    pub fn demand(&self) -> Demand {
        self.0.demand.clone()
    }

    /// Called only after the live issuer joins. Original Pipeline owners may
    /// remain retained, but no unissued consumer can demand new driver work.
    pub fn cancel(&self) {
        self.0.stopped.store(true, Ordering::Release);
        if let Some(pool) = self
            .0
            .pool
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            pool.cancel();
        }
        if let Some(wake) = &self.0.wake {
            wake.notify();
        }
    }

    pub fn start(
        &self,
        mut job: Job,
        cache_control: bool,
        observed_graphics: Option<&str>,
    ) -> Result<(), BootFault> {
        if self.0.stopped.load(Ordering::Acquire) {
            job.reject(nvn::Error::Invalid(
                "live native pipeline preparation cancelled",
            ));
            return Ok(());
        }
        let kind = job.kind();
        let pso = job.id();
        let probe = job.try_cached();
        platform::frame_trace::event(
            kind.trace(),
            format_args!("phase=cache_probe pso={pso} supported={cache_control} result={probe:?}",),
        );
        match probe {
            Ok(true) => {
                let count = self.0.restored[kind as usize].fetch_add(1, Ordering::Relaxed) + 1;
                if count.is_power_of_two() {
                    eprintln!("nvn: live {} cache-only installs={count}", kind.name());
                }
            }
            Err(error) => job.reject(error),
            Ok(false) => {
                let mut pool = self.0.pool.lock().map_err(fault)?;
                if self.0.stopped.load(Ordering::Acquire) {
                    job.reject(nvn::Error::Invalid(
                        "live native pipeline preparation cancelled",
                    ));
                    return Ok(());
                }
                if pool.is_none() {
                    let wake = self
                        .0
                        .wake
                        .as_ref()
                        .ok_or_else(|| fault("missing native pipeline compiler wake"))?;
                    *pool = Some(admission::Pool::start(wake, &self.0.demand)?);
                }
                pool.as_ref().unwrap().enqueue(job)?;
                if let Some(recipe) = observed_graphics {
                    eprintln!("native.live_graphics_pso recipe={recipe} pso={pso}");
                }
                let count = self.0.queued[kind as usize].fetch_add(1, Ordering::Relaxed) + 1;
                if count.is_power_of_two() {
                    eprintln!("nvn: live {} cold requests queued={count}", kind.name());
                }
            }
        }
        Ok(())
    }
}

/// Only the original artifact owner lends driver input words.
pub(in crate::graphics) struct Words(pub Arc<n::Artifact>);
impl AsRef<[u32]> for Words {
    fn as_ref(&self) -> &[u32] {
        &self.0.spirv
    }
}

pub(in crate::graphics) enum Job {
    Compute(nvn::ComputeJob<Words>),
    Graphics(nvn::GraphicsJob<Words>),
}

#[derive(Clone, Copy)]
enum Kind {
    Compute,
    Graphics,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Self::Compute => "compute",
            Self::Graphics => "graphics",
        }
    }

    fn trace(self) -> &'static str {
        match self {
            Self::Compute => "nvn_compute_pso",
            Self::Graphics => "nvn_graphics_pso",
        }
    }

    fn driver(self) -> DriverKind {
        match self {
            Self::Compute => DriverKind::Compute,
            Self::Graphics => DriverKind::Graphics,
        }
    }
}

impl Job {
    fn kind(&self) -> Kind {
        match self {
            Self::Compute(_) => Kind::Compute,
            Self::Graphics(_) => Kind::Graphics,
        }
    }

    fn id(&self) -> usize {
        match self {
            Self::Compute(job) => job.pipeline_identity(),
            Self::Graphics(job) => job.pipeline_identity(),
        }
    }

    fn words(&self) -> usize {
        match self {
            Self::Compute(job) => job.words(),
            Self::Graphics(job) => job.words(),
        }
    }

    fn try_cached(&mut self) -> Result<bool, nvn::Error> {
        match self {
            Self::Compute(job) => job.try_cached(),
            Self::Graphics(job) => job.try_cached(),
        }
    }

    fn compile(self) -> bool {
        match self {
            Self::Compute(job) => job.compile(),
            Self::Graphics(job) => job.compile(),
        }
    }

    fn reject(self, error: nvn::Error) {
        match self {
            Self::Compute(job) => job.reject(error),
            Self::Graphics(job) => job.reject(error),
        }
    }
}
