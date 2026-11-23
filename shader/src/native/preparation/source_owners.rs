//! Share immutable source owners across program serials, without pinning them.
use super::*;
use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex, Weak},
};

#[derive(Default)]
struct Owners {
    entries: HashMap<[u8; 32], Weak<Source>>,
    inserted: usize,
    requests: u64,
    shared: u64,
}

static OWNERS: LazyLock<Mutex<Owners>> = LazyLock::new(|| Mutex::new(Owners::default()));

/// Unpublished decode for one authenticated startup compute source.
pub struct StartupAnalysis {
    source: Arc<Source>,
    decoded: ampere_spirv::DecodedSource,
}

impl StartupAnalysis {
    pub fn retained_bytes(&self) -> usize {
        self.decoded
            .retained_bytes()
            .saturating_add(self.source.control().len())
            .saturating_add(self.source.code().len())
            .saturating_add(std::mem::size_of::<Source>() + 2 * std::mem::size_of::<usize>())
    }

    /// Transfer only a successful immutable decode. The first ordered
    /// consumer still owns shader errors and every mutable binding check.
    pub fn publish(self) -> Arc<Source> {
        let _ = self.source.decoded.set(Ok(self.decoded));
        self.source
    }
}

impl Source {
    /// Program serials own their lifetimes, not duplicate source analyses.
    pub fn shared(control: &[u8], code: &[u8], task: Option<Arc<Source>>) -> Arc<Self> {
        Self::intern(Self::new(control, code, task))
    }

    /// Authenticate the retained bytes before using the same owner as live
    /// program installation.
    pub fn load_shared_native(
        root: &std::path::Path,
        identity: &[u8; 32],
    ) -> Result<Arc<Self>, String> {
        Self::load_native(root, identity).map(Self::intern)
    }

    /// Prepare independently of the native pipeline and leave publication to
    /// the startup product's byte budget. A failed proof is not a boot fault.
    pub fn prepare_startup_compute(self: &Arc<Self>) -> Result<StartupAnalysis, Error> {
        if self.info()?.stage != Stage::Compute || self.task().is_some() {
            return Err(Error::Control);
        }
        let decoded = match self.decoded.get() {
            Some(result) => result.clone()?,
            None => ampere_spirv::DecodedSource::new(self.control.clone(), self.code.clone())?,
        };
        Ok(StartupAnalysis {
            source: self.clone(),
            decoded,
        })
    }

    /// Pair task identity without requalifying the already-owned mesh bytes.
    /// Decoding describes the mesh program alone; lowering still sees the task.
    pub fn shared_pair(mesh: &Self, task: Arc<Self>) -> Arc<Self> {
        let task_identity = crate::ampere::identity(task.control(), task.code()).ok();
        let pair = Self::intern(Self {
            task: Some(task),
            task_identity,
            identity: OnceLock::new(),
            scene_stage: OnceLock::new(),
            ..mesh.clone()
        });
        super::source_analysis::inherit_failure(mesh, &pair);
        pair
    }

    fn intern(source: Self) -> Arc<Self> {
        let source = Arc::new(source);
        let identity = source.identity();
        // Normalization and hashing precede the lock; analysis never runs here.
        let mut owners = OWNERS.lock().expect("native source owner index poisoned");
        owners.requests += 1;
        let result = if let Some(existing) = owners.entries.get(&identity).and_then(Weak::upgrade) {
            owners.shared += 1;
            existing
        } else {
            owners.inserted += 1;
            if owners.inserted >= 128 {
                owners.entries.retain(|_, entry| entry.strong_count() != 0);
                owners.inserted = 0;
            }
            owners.entries.insert(identity, Arc::downgrade(&source));
            Arc::clone(&source)
        };
        if owners.requests.is_power_of_two() {
            eprintln!(
                "native.source_owners requests={} shared={} indexed={}; complete immutable source/task identity, weak index, analyses shared by real owners",
                owners.requests,
                owners.shared,
                owners.entries.len(),
            );
        }
        result
    }
}
