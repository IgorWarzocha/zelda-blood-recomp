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
