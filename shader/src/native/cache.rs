//! Preparation lends artifacts to its bounded pipeline instead of pinning the
//! entire archive. Live compilation keeps its ordinary strong memoization.
use super::{
    ArchiveProgress, Artifact, CompileFailure, Source, Specialization, artifact_store, optimizer,
};
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{Arc, Weak},
};

#[derive(Default)]
pub struct Compiler {
    pub(super) artifacts: Artifacts,
    pub(super) directory: Option<PathBuf>,
    pub(super) persisted: HashSet<[u8; 32]>,
    pub(super) graphics_requests: HashSet<[u8; 32]>,
    pub(super) archive_progress: ArchiveProgress,
}

enum Entry {
    Live(Arc<Artifact>),
    Lent(Weak<Artifact>),
}

impl Entry {
    fn get(&self) -> Option<Arc<Artifact>> {
        match self {
            Self::Live(artifact) => Some(Arc::clone(artifact)),
            Self::Lent(artifact) => artifact.upgrade(),
        }
    }
}

pub(super) struct Artifacts {
    entries: HashMap<[u8; 32], Entry>,
    transient: bool,
}

impl Default for Artifacts {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            transient: false,
        }
    }
}

impl Artifacts {
    pub fn preparation() -> Self {
        Self {
            transient: true,
            ..Self::default()
        }
    }

    pub fn transient(&self) -> bool {
        self.transient
    }

    pub fn get(&self, key: &[u8; 32]) -> Option<Arc<Artifact>> {
        self.entries.get(key)?.get()
    }

    pub fn insert(&mut self, key: [u8; 32], artifact: Arc<Artifact>) {
        let entry = if self.transient {
            Entry::Lent(Arc::downgrade(&artifact))
        } else {
            Entry::Live(artifact)
        };
        self.entries.insert(key, entry);
    }

    pub fn extend(&mut self, worker: Self) {
        for (key, entry) in worker.entries {
            if let Some(artifact) = entry.get() {
                self.insert(key, artifact);
            }
        }
    }
}

impl Compiler {
    pub(super) fn compile_remembered(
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
        self.artifacts.insert(key, Arc::clone(&artifact));
        Ok(artifact)
    }
}
