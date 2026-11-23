//! Bounded compiler retention, with weak reuse of artifacts owned by consumers.
use super::{
    ArchiveProgress, Artifact, CompileFailure, Source, Specialization, Stage, artifact_store,
    optimizer,
};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    io::Write,
    mem::size_of,
    path::PathBuf,
    sync::{
        Arc, Weak,
        atomic::{AtomicU32, Ordering},
    },
};
mod shared;

#[derive(Default)]
pub struct Compiler {
    pub(super) artifacts: Artifacts,
    pub(super) shared: Arc<shared::Shared>,
    pub(super) directory: Option<PathBuf>,
    pub(super) persisted: HashSet<[u8; 32]>,
    pub(super) graphics_requests: HashSet<[u8; 32]>,
    pub(super) archive_progress: ArchiveProgress,
}

const MAX_RETAINED_BYTES: usize = 256 * 1024 * 1024;
// Small modules still consume a hash entry and an allocation. Charge a floor
// without making the number of differently sized products the eviction budget.
const MIN_RETAINED_BYTES: usize = 64 * 1024;
const INDEX_PRUNE_INTERVAL: usize = 256;

/// The exact store product selected by the compiler, including optimizer policy.
#[derive(Clone, Copy)]
pub struct ArtifactUse(pub(super) [u8; 32]);

struct Entry {
    artifact: Weak<Artifact>,
    retained: Option<Arc<Artifact>>,
    bytes: usize,
    referenced: bool,
}

struct ColdCompilation {
    job: u64,
    started: std::time::Instant,
    success: bool,
}

impl ColdCompilation {
    fn begin(source: &Source, key: &[u8; 32], stage: Stage) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let sequence = NEXT
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
                value.checked_add(1)
            })
            .expect("native compiler job identity exhausted");
        let receipt = Self {
            job: (u64::from(std::process::id()) << 32) | u64::from(sequence),
            started: std::time::Instant::now(),
            success: false,
        };
        publish_compilation(format!(
            "native.artifact_compile begin job={} source={} key={} stage={stage:?}\n",
            receipt.job,
            crate::identity::hex_encode(&source.identity()),
            crate::identity::hex_encode(key),
        ));
        receipt
    }
}

impl Drop for ColdCompilation {
    fn drop(&mut self) {
        publish_compilation(format!(
            "native.artifact_compile end job={} success={} elapsed_ms={}\n",
            self.job,
            self.success,
            self.started.elapsed().as_millis()
        ));
    }
}

fn publish_compilation(line: String) {
    // Formatting directly to shared stderr can interleave fields from separate
    // compiler processes. One short write keeps the lifecycle record intact.
    let _ = std::io::stderr().lock().write_all(line.as_bytes());
}

pub(super) struct Artifacts {
    entries: HashMap<[u8; 32], Entry>,
    order: VecDeque<[u8; 32]>,
    retained_bytes: usize,
    inserted_since_prune: usize,
    evicted: u64,
    transient: bool,
    retain_products: bool,
}

impl Default for Artifacts {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            order: VecDeque::new(),
            retained_bytes: 0,
            inserted_since_prune: 0,
            evicted: 0,
            transient: false,
            retain_products: true,
        }
    }
}

impl Artifacts {
    pub fn preparation() -> Self {
        Self {
            transient: true,
            retain_products: false,
            ..Self::default()
        }
    }

    pub fn transient(&self) -> bool {
        self.transient
    }

    pub fn retain_prepared_products(&mut self) {
        self.retain_products = true;
    }

    pub fn get(&mut self, key: &[u8; 32]) -> Option<Arc<Artifact>> {
        let artifact = self.entries.get(key)?.artifact.upgrade();
        if let Some(artifact) = &artifact {
            self.retain(*key, artifact);
        } else {
            self.entries.remove(key);
        }
        artifact
    }

    pub fn insert(&mut self, key: [u8; 32], artifact: Arc<Artifact>) {
        self.prune();
        if let Some(old) = self.entries.remove(&key)
            && old.retained.is_some()
        {
            self.retained_bytes -= old.bytes;
            self.order.retain(|old| *old != key);
        }
        self.entries.insert(
            key,
            Entry {
                artifact: Arc::downgrade(&artifact),
                retained: None,
                bytes: artifact_bytes(&artifact).max(MIN_RETAINED_BYTES),
                referenced: false,
            },
        );
        self.retain(key, &artifact);
    }

    pub fn extend(&mut self, worker: Self) {
        for (key, mut entry) in worker.entries {
            // Handoff never promotes a worker's temporary consumer into a
            // permanent owner. The first actual live use may retain it.
            drop(entry.retained.take());
            if entry.artifact.strong_count() == 0
                || self
                    .entries
                    .get(&key)
                    .is_some_and(|old| old.artifact.strong_count() != 0)
            {
                continue;
            }
            self.prune();
            entry.referenced = false;
            self.entries.insert(key, entry);
        }
    }

    fn prune(&mut self) {
        self.inserted_since_prune += 1;
        if self.inserted_since_prune >= INDEX_PRUNE_INTERVAL {
            self.entries
                .retain(|_, entry| entry.artifact.strong_count() != 0);
            self.inserted_since_prune = 0;
        }
    }

    fn retain(&mut self, key: [u8; 32], artifact: &Arc<Artifact>) {
        if !self.retain_products {
            return;
        }
        let entry = self.entries.get_mut(&key).expect("indexed artifact");
        if entry.retained.is_some() {
            // Second-chance replacement makes a hot hit O(1), without a
            // recency-list search or allocating another queue entry.
            entry.referenced = true;
            return;
        }
        if entry.bytes > MAX_RETAINED_BYTES {
            return;
        }
        entry.retained = Some(Arc::clone(artifact));
        entry.referenced = true;
        self.retained_bytes += entry.bytes;
        self.order.push_back(key);
        let mut report = false;
        while self.retained_bytes > MAX_RETAINED_BYTES {
            let key = self.order.pop_front().expect("retained artifact order");
            let entry = self.entries.get_mut(&key).expect("retained artifact index");
            if entry.referenced {
                entry.referenced = false;
                self.order.push_back(key);
                continue;
            }
            // Real products and queued consumers keep their own Arc, including
            // pointer identities. Eviction removes only this compiler's owner.
            drop(entry.retained.take());
            self.retained_bytes -= entry.bytes;
            self.evicted += 1;
            report |= self.evicted.is_power_of_two();
        }
        if report {
            eprintln!(
                "native.artifact_cache retained={} charged_bytes={} indexed={} evicted={}; budget is compiler ownership, external product/queue owners remain live",
                self.order.len(),
                self.retained_bytes,
                self.entries.len(),
                self.evicted,
            );
        }
    }
}

fn artifact_bytes(artifact: &Artifact) -> usize {
    fn vector<T>(items: &Vec<T>) -> usize {
        items.capacity().saturating_mul(size_of::<T>())
    }
    let interface = &artifact.interface;
    let mut bytes = size_of::<Artifact>() + 2 * size_of::<usize>();
    for size in [
        vector(&artifact.spirv),
        vector(&interface.constants),
        vector(&interface.images),
        vector(&interface.samplers),
        vector(&interface.image_uses),
        vector(&interface.inputs),
        vector(&interface.outputs),
    ] {
        bytes = bytes.saturating_add(size);
    }
    for image in &interface.images {
        bytes = bytes.saturating_add(vector(&image.instructions));
    }
    for sampler in &interface.samplers {
        bytes = bytes.saturating_add(vector(&sampler.address_modes));
    }
    bytes
}

impl Compiler {
    /// Live users can reuse an already checked product without reconstructing
    /// its compiler key. This reports the use to the existing eviction owner.
    pub fn touch_artifact(&mut self, receipt: ArtifactUse, artifact: &Arc<Artifact>) {
        let Some(entry) = self.artifacts.entries.get_mut(&receipt.0) else {
            if self
                .shared
                .get(&receipt.0)
                .ok()
                .flatten()
                .is_some_and(|owner| Arc::ptr_eq(&owner, artifact))
            {
                self.artifacts.insert(receipt.0, artifact.clone());
            }
            return;
        };
        if !std::ptr::eq(entry.artifact.as_ptr(), Arc::as_ptr(artifact)) {
            return;
        }
        if entry.retained.is_some() {
            entry.referenced = true;
        } else {
            self.artifacts.retain(receipt.0, artifact);
        }
    }

    /// A supervised startup compiler has already observed an optimizer
    /// allocation failure for this exact source and specialization.
    pub fn compile_allocation_fallback(
        &mut self,
        source: &Source,
        specialization: &Specialization,
    ) -> Result<Arc<Artifact>, CompileFailure> {
        self.remember(source)?;
        let canonical = artifact_store::specialization(source, specialization)?;
        let normal = artifact_store::key(source, &canonical, true);
        let key = optimizer::bounded::key(&normal);
        let mut receipt = ColdCompilation::begin(source, &key, source.info()?.stage);
        let (mut artifact, _) = super::emit(source, &canonical, false)?;
        optimizer::bounded::optimize(&mut artifact, canonical.dynamic_texture_offsets)?;
        let root = self.directory.as_ref().ok_or_else(|| {
            CompileFailure::SourcePersistence(
                "startup allocation fallback has no artifact store".into(),
            )
        })?;
        artifact_store::remember(root, &key, &artifact)
            .map_err(CompileFailure::SourcePersistence)?;
        let artifact = self.publish_artifact(key, Arc::new(artifact))?;
        receipt.success = true;
        eprintln!(
            "native optimizer: bounded allocation fallback source={} exact_key={} product_key={}; Vulkan input/output validated",
            crate::identity::hex_encode(&source.identity()),
            crate::identity::hex_encode(&normal),
            crate::identity::hex_encode(&key),
        );
        Ok(artifact)
    }

    pub(super) fn compile_remembered(
        &mut self,
        source: &Source,
        specialization: &Specialization,
    ) -> Result<(ArtifactUse, Arc<Artifact>), CompileFailure> {
        let canonical = artifact_store::specialization(source, specialization)?;
        let keys = super::prepared::Keys::new(source, &canonical)?;
        self.compile_keys(source, specialization, &canonical, &keys)
    }

    /// Required work on the original compiler demand, after the live request
    /// has been journalled by its ordered admission owner.
    pub fn compile_executable(
        &mut self,
        request: &super::ExecutableRequest,
    ) -> Result<(ArtifactUse, Arc<Artifact>), CompileFailure> {
        self.compile_keys(
            request.source(),
            request.specialization(),
            request.canonical(),
            request.keys(),
        )
    }

    fn compile_keys(
        &mut self,
        source: &Source,
        exact: &Specialization,
        specialization: &Specialization,
        keys: &super::prepared::Keys,
    ) -> Result<(ArtifactUse, Arc<Artifact>), CompileFailure> {
        let optimize = keys.optimize;
        match self.prepared_keys(source, exact, specialization, keys) {
            Ok(Some((key, artifact))) => {
                if optimize {
                    optimizer::cache_hit();
                }
                return Ok((ArtifactUse(key), artifact));
            }
            Ok(None) => (),
            Err(error) => eprintln!("native artifact rejected, recompiling: {error}"),
        }
        let normal_key = keys.normal;
        let large_key = keys.large;
        let started = std::time::Instant::now();
        let mut receipt = ColdCompilation::begin(source, &normal_key, source.info()?.stage);
        let (artifact, large_cfg) = super::emit(source, specialization, optimize)?;
        let key = if large_cfg { large_key } else { normal_key };
        let artifact = Arc::new(artifact);
        // Cache every optimized product to avoid repeating external passes.
        // Ordinary emission retains only expensive artifacts, never live owners.
        if self.artifacts.transient()
            || optimize
            || started.elapsed() >= std::time::Duration::from_millis(20)
        {
            if let Some(root) = &self.directory {
                artifact_store::remember(root, &key, &artifact)
                    .map_err(CompileFailure::SourcePersistence)?;
            }
        }
        let artifact = self.publish_artifact(key, artifact)?;
        receipt.success = true;
        Ok((ArtifactUse(key), artifact))
    }
}

impl CompileFailure {
    pub fn optimizer_allocation_exhausted(&self) -> bool {
        optimizer::bounded::exhausted(self)
    }
}
