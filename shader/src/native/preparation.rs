//! Preparation API and worker ownership; no guest emission or optimizer policy.
pub use super::cache::ArtifactUse;
use super::*;

mod cold;
mod graphics_requests;
mod image_family;
mod source_analysis;
mod source_owners;
mod vertex;
pub use cold::ColdRequest;
pub use graphics_requests::GraphicsRequest;
pub use image_family::{
    IMAGE_PREPARATION_FAMILY_LIMIT, ImagePreparationCandidate, ImagePreparationFamily,
    ImagePreparationProjection, ImagePreparationRejection, image_preparation_family,
    image_preparation_projection,
};
pub use source_analysis::{PacketSourceObserver, PacketSourceSample};
pub use vertex::{
    AssetVertexCandidate, AssetVertexInput, AssetVertexSource, VertexCandidateError, VertexDevice,
    asset_vertex_candidate,
};

pub fn compiler_identity() -> &'static str {
    const BASE: &str = env!("ZELDA_DIRECT_COMPILER_ID");
    if !ampere_spirv::vertex_r2ur_shared_election() {
        return BASE;
    }
    static PILOT: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    PILOT.get_or_init(|| {
        let input = format!("{BASE}:vertex-r2ur-shared-election");
        crate::identity::hex_encode(&crate::sha256::sha256(input.as_bytes()))
    })
}

pub fn preparation_digest(bytes: &[u8]) -> [u8; 32] {
    crate::sha256::sha256(bytes)
}

/// Current code-equivalent inputs, before selecting the effective optimizer
/// policy. Schedulers may share their job; this is never a readiness receipt.
pub fn compilation_identity(
    source: &Source,
    specialization: &Specialization,
) -> Result<[u8; 32], CompileFailure> {
    let canonical = artifact_store::specialization(source, specialization)?;
    Ok(artifact_store::key(
        source,
        &canonical,
        optimizer::enabled()?,
    ))
}

pub fn cold_source_bytes(source: &Source) -> usize {
    source
        .code()
        .len()
        .saturating_add(source.task().map_or(0, |task| task.code().len()))
}

/// Exact compute and graphics specialization for the native NVN backend.
#[derive(Clone, Copy)]
pub struct NativeDeviceSpecialization {
    /// Zero when runtime descriptor arrays are not enabled on the execution device.
    pub sampled_limit: u32,
    pub subgroup_size: u32,
    /// Device support for cooperative F16 with a required full wave32.
    pub cooperative_matrix: bool,
    pub vulkan_memory_model: bool,
    pub preserved_float16: bool,
    pub denorm_flush_32: bool,
    pub dynamic_texture_offsets: bool,
}

impl NativeDeviceSpecialization {
    pub fn project(
        self,
        source: &Source,
        mut spec: Specialization,
    ) -> Result<Specialization, Error> {
        let info = source.info()?;
        spec.subgroup_size = self.subgroup_size;
        spec.preserved_float16 = self.preserved_float16;
        spec.denorm_flush_32 = self.denorm_flush_32;
        spec.dynamic_texture_offsets = self.dynamic_texture_offsets;
        spec.runtime_sampled_images = self.sampled_limit != 0
            && matches!(info.stage, Stage::Vertex | Stage::Fragment)
            && spec.images.iter().any(|b| b.runtime_array(true))
            && spec
                .images
                .iter()
                .filter(|b| b.kind == ImageKind::Sampled)
                .map(|b| u64::from(b.count))
                .sum::<u64>()
                <= u64::from(self.sampled_limit);
        spec.fault_capture = false;
        spec.vulkan_memory_model = self.vulkan_memory_model && info.stage == Stage::Compute;
        spec.cooperative_matrix = self.cooperative_matrix
            && self.subgroup_size == 32
            && info.stage == Stage::Compute
            && info.local_size[0].is_multiple_of(32)
            && source.has_compute_hmma()?;
        Ok(spec)
    }
}

impl Source {
    /// Match only declared instructions, never the constant tail.
    pub fn has_compute_hmma(&self) -> Result<bool, Error> {
        if self.info()?.stage != Stage::Compute {
            return Ok(false);
        }
        // The checked compute source has no graphics instruction header.
        let end = u32::from_le_bytes(self.control()[0x38..0x3c].try_into().unwrap()) as usize;
        Ok(self.code()[..end].chunks_exact(16).any(|instruction| {
            u16::from_le_bytes([instruction[0], instruction[1]]) & 0x0fff == 0x23c
        }))
    }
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
            shared: Arc::clone(&self.shared),
            ..Default::default()
        }
    }

    /// Long-lived inventory preparation reuses canonical checked products
    /// under the ordinary compiler byte budget. Retention does not turn its
    /// candidate requests into live observations or executable admission.
    pub fn retain_prepared_products(&mut self) {
        self.artifacts.retain_prepared_products();
    }

    pub fn merge_prepared(&mut self, worker: Self) -> Result<(), CompileFailure> {
        if self.directory != worker.directory {
            return Err(CompileFailure::SourcePersistence(
                "native preparation worker source directory mismatch".into(),
            ));
        }
        if !Arc::ptr_eq(&self.shared, &worker.shared) {
            self.shared.extend(&worker.shared)?;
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

    /// The current immutable-source store, also owned by pending cold jobs.
    pub fn source_directory(&self) -> Option<&std::path::Path> {
        self.directory.as_deref()
    }

    pub fn compile(
        &mut self,
        source: &Source,
        specialization: &Specialization,
    ) -> Result<Arc<Artifact>, CompileFailure> {
        self.compile_live(source, specialization)
            .map(|(_, artifact)| artifact)
    }

    pub fn compile_live(
        &mut self,
        source: &Source,
        specialization: &Specialization,
    ) -> Result<(ArtifactUse, Arc<Artifact>), CompileFailure> {
        self.remember(source)?;
        self.remember_live_request(source, specialization)?;
        self.compile_remembered(source, specialization)
    }

    /// Same ordinary artifact path, without claiming this candidate was a live
    /// draw request. Offline callers still own bounded child admission.
    pub fn compile_candidate(
        &mut self,
        source: &Source,
        specialization: &Specialization,
    ) -> Result<Arc<Artifact>, CompileFailure> {
        self.remember(source)?;
        self.compile_remembered(source, specialization)
            .map(|(_, artifact)| artifact)
    }

    /// Retain the actual address-free request before its first cold attempt.
    /// This is not an artifact/PSO success receipt. Workers stay transient.
    pub fn remember_live_request(
        &mut self,
        source: &Source,
        specialization: &Specialization,
    ) -> Result<(), CompileFailure> {
        if !self.artifacts.transient() && source.info()?.stage != Stage::Compute {
            self.remember(source)?;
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
