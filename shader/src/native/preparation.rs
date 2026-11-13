//! Preparation API and worker ownership; no guest emission or optimizer policy.
use super::*;

mod cold;
mod graphics_requests;
pub use cold::ColdRequest;
pub use graphics_requests::GraphicsRequest;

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

impl Compiler {
    /// Workers lend artifacts to their bounded consumers, not an archive-sized
    /// strong cache. Immutable inputs may be shared without a compiler mutex.
    pub fn fork_worker(&self) -> Self {
        Self {
            directory: self.directory.clone(),
            artifacts: cache::Artifacts::preparation(),
            ..Default::default()
        }
    }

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
            self.graphics_requests.clear();
        }
    }

    pub fn compile(
        &mut self,
        source: &Source,
        specialization: &Specialization,
    ) -> Result<Arc<Artifact>, CompileFailure> {
        self.remember(source)?;
        let artifact = self.compile_remembered(source, specialization)?;
        self.remember_live_request(source, specialization)?;
        Ok(artifact)
    }

    /// Record only after a complete artifact has been compiled or validated.
    /// Isolated workers stay transient; the live consumer owns this receipt.
    pub fn remember_live_request(
        &mut self,
        source: &Source,
        specialization: &Specialization,
    ) -> Result<(), CompileFailure> {
        if !self.artifacts.transient() && source.info()?.stage != Stage::Compute {
            self.remember_graphics_request(source, specialization)?;
        }
        Ok(())
    }

    /// Retain the immutable producer even when analysis rejects an opcode.
    pub fn remember(&mut self, source: &Source) -> Result<(), CompileFailure> {
        if let Some(root) = &self.directory {
            if !self.persisted.contains(&source.identity()) {
                persistence::remember(root, source).map_err(CompileFailure::SourcePersistence)?;
                self.persisted.insert(source.identity());
            }
        }
        Ok(())
    }
}
