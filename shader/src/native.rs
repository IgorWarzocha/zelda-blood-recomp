//! Direct native Ampere compilation and owned source identity.
//!
//! This boundary does not accept already-lowered Maxwell bytes. The runtime
//! retains the original immutable source, including its paired task producer.

use std::{
    collections::HashSet,
    path::PathBuf,
    sync::{Arc, OnceLock},
};

pub use ampere_spirv::analyze;
pub use ampere_spirv::inspect;
pub use ampere_spirv::{Error, Stage, interface::*};
mod artifact_codec;
mod artifact_store;
mod cache;
mod eligibility;
mod optimizer;
mod persistence;
mod prepared;

pub use eligibility::{ArchiveEligibility, ArchiveProgress};

pub fn compiler_identity() -> &'static str {
    env!("ZELDA_DIRECT_COMPILER_ID")
}

pub fn preparation_digest(bytes: &[u8]) -> [u8; 32] {
    crate::sha256::sha256(bytes)
}

pub fn publish_preparation_record(path: &std::path::Path, bytes: &[u8]) -> Result<(), String> {
    crate::ampere::provenance::atomic(path, bytes)
}

#[derive(Clone, Copy, Debug)]
pub struct OptimizerProgress {
    pub active: usize,
    pub completed: u64,
    pub cache_hits: u64,
}

pub fn optimizer_progress() -> OptimizerProgress {
    optimizer::progress()
}

pub fn optimization_enabled() -> Result<bool, CompileFailure> {
    optimizer::enabled()
}

#[derive(Clone, Debug)]
pub struct Source {
    control: Arc<[u8]>,
    code: Arc<[u8]>,
    task: Option<Arc<Source>>,
    task_identity: Option<u64>,
    identity: OnceLock<[u8; 32]>,
    analysis: OnceLock<Result<Arc<Analysis>, Error>>,
    info: OnceLock<Result<ProgramInfo, Error>>,
}

impl Source {
    pub fn new(control: &[u8], code: &[u8], task: Option<Arc<Source>>) -> Self {
        let normalized = (|| {
            let length = |at| {
                control
                    .get(at..at + 4)
                    .map(|bytes| u32::from_le_bytes(bytes.try_into().unwrap()) as usize)
            };
            let controls = match length(0x30)? {
                0 => 0xd8,
                count => count,
            };
            let codes = length(0x38)?.max(length(0x44)?);
            Some((control.get(..controls)?, code.get(..codes)?))
        })();
        let (control, code) = normalized.unwrap_or((control, code));
        let task_identity = task
            .as_ref()
            .and_then(|task| crate::ampere::identity(task.control(), task.code()).ok());
        Self {
            control: Arc::from(control),
            code: Arc::from(code),
            task,
            task_identity,
            identity: OnceLock::new(),
            analysis: OnceLock::new(),
            info: OnceLock::new(),
        }
    }

    pub fn identity(&self) -> [u8; 32] {
        *self.identity.get_or_init(|| {
            let mut bytes = b"NATIVE-AMPERE-SOURCE-1".to_vec();
            for part in [&*self.control, &*self.code] {
                bytes.extend_from_slice(&(part.len() as u64).to_le_bytes());
                bytes.extend_from_slice(part);
            }
            if let Some(task) = &self.task {
                bytes.extend_from_slice(&task.identity());
                bytes.extend_from_slice(&self.task_identity.unwrap_or(0).to_le_bytes());
            }
            crate::sha256::sha256(&bytes)
        })
    }

    pub fn control(&self) -> &[u8] {
        &self.control
    }
    pub fn code(&self) -> &[u8] {
        &self.code
    }
    pub fn task(&self) -> Option<&Arc<Source>> {
        self.task.as_ref()
    }

    pub fn info(&self) -> Result<ProgramInfo, Error> {
        *self.info.get_or_init(|| inspect(&self.control, &self.code))
    }

    pub fn analysis(&self) -> Result<Arc<Analysis>, Error> {
        self.analysis
            .get_or_init(|| analyze(&self.control, &self.code).map(Arc::new))
            .clone()
    }

    pub fn load_original(root: &std::path::Path, identity: &[u8; 32]) -> Result<Self, String> {
        let (control, code, task) = crate::ampere::provenance::load_original(root, identity)?;
        let task_identity = task.as_ref().map(|(_, id)| *id);
        let task = task.map(|(control, _)| Arc::new(Self::new(&control, &[], None)));
        let mut source = Self::new(&control, &code, task);
        source.task_identity = task_identity;
        Ok(source)
    }
}

#[derive(Clone, Debug)]
pub enum CompileFailure {
    Shader(Error),
    SourcePersistence(String),
    Optimizer(String),
}

impl std::fmt::Display for CompileFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Shader(error) => error.fmt(f),
            Self::SourcePersistence(error) => write!(f, "native source persistence: {error}"),
            Self::Optimizer(error) => write!(f, "native SPIRV-Tools optimization: {error}"),
        }
    }
}
impl std::error::Error for CompileFailure {}
impl From<Error> for CompileFailure {
    fn from(error: Error) -> Self {
        Self::Shader(error)
    }
}

#[derive(Default)]
pub struct Compiler {
    artifacts: cache::Artifacts,
    directory: Option<PathBuf>,
    persisted: HashSet<[u8; 32]>,
    archive_progress: ArchiveProgress,
}

impl Compiler {
    /// Independent CPU compiler for a bounded preparation worker. Immutable
    /// Sources/Artifacts may be shared, but compilation never holds an owner
    /// mutex and does not clone another worker's growing artifact cache.
    pub fn fork_worker(&self) -> Self {
        Self {
            directory: self.directory.clone(),
            artifacts: cache::Artifacts::preparation(),
            ..Default::default()
        }
    }

    /// Join a completed preparation worker without repeating its first live
    /// CPU compilation. Reject cross-root merges instead of mixing producers.
    pub fn merge_prepared(&mut self, worker: Self) -> Result<(), CompileFailure> {
        if self.directory != worker.directory {
            return Err(CompileFailure::SourcePersistence(
                "native preparation worker source directory mismatch".into(),
            ));
        }
        self.artifacts.extend(worker.artifacts);
        self.persisted.extend(worker.persisted);
        self.archive_progress.cache_hits += worker.archive_progress.cache_hits;
        self.archive_progress.analyzed += worker.archive_progress.analyzed;
        Ok(())
    }

    pub fn set_directory(&mut self, directory: &std::path::Path) {
        if self.directory.as_deref() != Some(directory) {
            self.directory = Some(directory.to_path_buf());
            self.persisted.clear();
        }
    }

    pub fn compile(
        &mut self,
        source: &Source,
        specialization: &Specialization,
    ) -> Result<Arc<Artifact>, CompileFailure> {
        self.remember(source)?;
        self.compile_remembered(source, specialization)
    }

    /// Retain the immutable producer before analysis can reject a new opcode.
    pub fn remember(&mut self, source: &Source) -> Result<(), CompileFailure> {
        if let Some(root) = &self.directory {
            if !self.persisted.contains(&source.identity()) {
                persistence::remember(root, source).map_err(CompileFailure::SourcePersistence)?;
                self.persisted.insert(source.identity());
            }
        }
        Ok(())
    }

    fn compile_remembered(
        &mut self,
        source: &Source,
        specialization: &Specialization,
    ) -> Result<Arc<Artifact>, CompileFailure> {
        let optimize = optimizer::enabled()?;
        let normal_key = artifact_store::key(source, specialization, optimize);
        let large_key = optimizer::policy::cache_key(&normal_key);
        let keys = if optimize {
            vec![large_key, normal_key]
        } else {
            vec![normal_key]
        };
        for key in keys {
            if let Some(artifact) = self.artifacts.get(&key) {
                return Ok(artifact);
            }
            let Some(root) = &self.directory else {
                continue;
            };
            match artifact_store::load(root, &key, source) {
                Ok(Some(artifact)) => {
                    if optimize && key == normal_key && optimizer::policy::large_cfg(&artifact) {
                        continue;
                    }
                    if optimize {
                        optimizer::cache_hit();
                    }
                    let artifact = Arc::new(artifact);
                    self.artifacts.insert(key, Arc::clone(&artifact));
                    return Ok(artifact);
                }
                Ok(None) => {}
                Err(error) => eprintln!("native artifact rejected, recompiling: {error}"),
            }
        }
        let started = std::time::Instant::now();
        let mut artifact = ampere_spirv::compile(
            &source.control,
            &source.code,
            source
                .task
                .as_ref()
                .map(|task| (&*task.control, &*task.code)),
            specialization,
        )?;
        let large_cfg = optimize && optimizer::policy::large_cfg(&artifact);
        let key = if large_cfg { large_key } else { normal_key };
        if optimize {
            optimizer::optimize(
                &mut artifact,
                large_cfg,
                specialization.dynamic_texture_offsets,
            )?;
        }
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
        self.artifacts.insert(key, Arc::clone(&artifact));
        Ok(artifact)
    }
}
