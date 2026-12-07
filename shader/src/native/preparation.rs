//! Preparation API and worker ownership; no guest emission or optimizer policy.
pub use super::cache::ArtifactUse;
pub use super::optimizer::OptimizerCancellation;
use super::*;
pub use crate::ampere::provenance::ARCHIVE_STAGE_PASS;

mod cold;
mod graphics_requests;
mod image_family;
pub(super) mod product_files;
mod source_analysis;
mod source_owners;
mod vertex;
pub use cold::ColdRequest;
pub use graphics_requests::{GraphicsDeclaration, GraphicsRequest};
pub use image_family::{
    IMAGE_PREPARATION_FAMILY_LIMIT, ImagePreparationCandidate, ImagePreparationFamily,
    ImagePreparationProjection, ImagePreparationRejection, image_preparation_family,
    image_preparation_projection,
};
pub use product_files::{
    NATIVE_PRODUCTS, initialize_native_products, native_products_filename, native_products_path,
    seal_native_products,
};
pub use source_analysis::{
    KnownComputeSources, PacketSourceObserver, PacketSourceSample, SourceAnalysisFailure,
};
pub(super) use vertex::required_inputs as required_vertex_inputs;
pub use vertex::{AssetVertexInput, AssetVertexSource, VertexCandidateError, VertexDevice};

pub fn compiler_identity() -> &'static str {
    const BASE: &str = env!("ZELDA_DIRECT_COMPILER_ID");
    static IDENTITY: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    IDENTITY.get_or_init(|| {
        let mode = super::optimizer::mode().identity_tag();
        let input = format!("{BASE}:vertex-r2ur-shared-election:{mode}");
        crate::identity::hex_encode(&crate::sha256::sha256(input.as_bytes()))
    })
}

/// True only when an opt-in external SPIRV-Tools pass (`ZELDA_SPIRV_OPT=1` or
/// `ZELDA_VALIDATE_SPIRV=1`) requires isolated child-process memory bounds.
pub fn uses_external_optimizer() -> bool {
    super::optimizer::mode().uses_validator()
}

/// Static NVN2 constant-bank policy derived purely from `Analysis`:
/// returns `(readonly_constant_banks, qualified_constant_banks)` matching the
/// live non-patched runtime contract (`Launch::Graphics`, `Launch::Compute`).
pub fn static_constant_policy(analysis: &Analysis) -> (u32, u32) {
    let info = analysis.program;
    let mut present = [false; CBUF_COUNT];
    for usage in &analysis.constants {
        if let Some(slot) = present.get_mut(usize::from(usage.bank)) {
            *slot = true;
        }
    }
    let storage = |slot: usize| -> Option<(bool, usize, usize)> {
        if !present.get(slot).copied().unwrap_or(false) {
            return None;
        }
        match slot {
            0 => Some((
                false,
                0,
                if info.stage == Stage::Compute {
                    0x800
                } else {
                    0x1000
                },
            )),
            1 if info.constants_bytes != 0 => Some((
                true,
                info.constants_offset as usize,
                info.constants_bytes as usize,
            )),
            2 if info.stage != Stage::Compute => Some((false, 0, 0x568)),
            17 if info.stage != Stage::Geometry => Some((false, 0, 256)),
            _ => None,
        }
    };
    let user_cbuf_end: usize = match info.stage {
        Stage::Geometry => 18,
        _ => 17,
    };
    let mut qualified = 0u32;
    for used in &analysis.native_constants {
        let slot = usize::from(used.bank);
        if slot >= CBUF_COUNT {
            continue;
        }
        let covers = if slot >= 3 && slot < user_cbuf_end {
            // Host verifies aligned user-bank extent per draw/dispatch before setting bit `slot`.
            used.minimum_bytes != 0
        } else {
            match storage(slot) {
                Some((true, offset, len)) => {
                    offset.is_multiple_of(4) && len != 0 && len >= used.minimum_bytes as usize
                }
                Some((false, _, len)) => len != 0 && len >= used.minimum_bytes as usize,
                _ => false,
            }
        };
        if covers {
            qualified |= 1u32 << slot;
        }
    }
    if let Some(bytes) = analysis.qualified_constant_bytes {
        let c1_ok = matches!(storage(1), Some((true, offset, len))
            if offset == info.constants_offset as usize
                && len == info.constants_bytes as usize
                && offset.is_multiple_of(4)
                && len >= bytes as usize);
        if c1_ok {
            qualified |= 1u32 << 1;
        } else {
            qualified &= !(1u32 << 1);
        }
    }
    // On Ampere/NVN, all 18 constant banks are read-only for the invocation's
    // lifetime (host orders producer writes via PhysicalReadRole::Uniform
    // before dispatch; indirect C0 patches clear bit 0 in `banks.rs`).
    let readonly = (1u32 << CBUF_COUNT) - 1;
    (readonly, qualified)
}

pub fn readonly_constant_banks(analysis: &Analysis) -> u32 {
    static_constant_policy(analysis).0
}

/// Compile the canonical source-owned domain, not arbitrary descriptor rows.
/// Graphics IO still comes from the owner of the actual draw.
pub fn archive_shader_base(
    analysis: &Analysis,
    sampled_limit: u32,
) -> Result<Specialization, String> {
    archive_shader_fixed(analysis, sampled_limit)?.ok_or_else(|| {
        "source image uses are not eligible for canonical sampled layout".into()
    })
}

/// One sampled layout: unsigned 2D views when the source uses them, and the
/// two direct vertex slots when either one can be the null. Mixed and split
/// products are this layout, not a second descriptor shape.
pub fn archive_shader_fixed(
    analysis: &Analysis,
    sampled_limit: u32,
) -> Result<Option<Specialization>, String> {
    let uint = matches!(analysis.program.stage, Stage::Vertex | Stage::Fragment)
        && analysis
            .images
            .iter()
            .any(|usage| usage.supports_canonical_uint());
    let domain = if uint {
        CanonicalSampledDomain::FloatAndUint2D
    } else {
        CanonicalSampledDomain::Float
    };
    let Some(mut spec) = archive_shader_base_for_domain(analysis, sampled_limit, domain)? else {
        return Ok(None);
    };
    if sampled_limit >= 2
        && let Some(slots) = vertex_sampled_slot_split(analysis.program, &analysis.images)
        && !spec.images.is_empty()
    {
        let color = spec.images[0].clone();
        spec.images = slots
            .into_iter()
            .enumerate()
            .map(|(index, handle)| ImageBinding {
                binding: color.binding + index as u32,
                instructions: analysis
                    .images
                    .iter()
                    .filter(|usage| usage.handle == handle)
                    .map(|usage| usage.instruction)
                    .collect(),
                ..color.clone()
            })
            .collect();
    }
    Ok(Some(spec))
}

/// A finite optional archive executable, sharing the ordinary device/ABI
/// projection. This is not a statement that a particular draw uses the domain.
pub fn archive_shader_base_for_domain(
    analysis: &Analysis,
    sampled_limit: u32,
    domain: CanonicalSampledDomain,
) -> Result<Option<Specialization>, String> {
    let (readonly_constant_banks, qualified_constant_banks) = static_constant_policy(analysis);
    let mut spec = Specialization {
        readonly_constant_banks,
        qualified_constant_banks,
        ..Default::default()
    };
    if analysis.has_typed_images() {
        if sampled_limit == 0 && analysis.needs_sampled_descriptors() {
            return Err("device does not enable canonical sampled descriptor arrays".into());
        }
        let Some(layout) = CanonicalSampledLayout::for_domain(analysis, domain) else {
            return Ok(None);
        };
        layout.apply(&mut spec);
    } else if domain != CanonicalSampledDomain::Float {
        return Ok(None);
    }
    Ok(Some(spec))
}

pub fn has_vertex_sampled_slot_split(info: ProgramInfo, uses: &[ImageUse]) -> bool {
    vertex_sampled_slot_split(info, uses).is_some()
}

fn vertex_sampled_slot_split(info: ProgramInfo, uses: &[ImageUse]) -> Option<[ImageHandle; 2]> {
    let driver = info.driver;
    if info.stage != Stage::Vertex || !matches!(driver.kind, DriverKind::Graphics { .. }) {
        return None;
    }
    let first = uses.first()?.handle;
    let mut second = None;
    let start = driver.texture_start();
    let end = driver.image_start();
    for usage in uses {
        if usage.opcode != 0xb60
            || usage.kind != ImageKind::Sampled
            || usage.access != ACCESS_READ
            || usage.dimension != 1
            || usage.comparison
            || !matches!(usage.handle, ImageHandle::Constant { bank, byte }
                if bank == driver.handle_bank() && (start..end).contains(&byte)
                    && (byte - start).is_multiple_of(8))
        {
            return None;
        }
        if usage.handle != first && *second.get_or_insert(usage.handle) != usage.handle {
            return None;
        }
    }
    Some([first, second?])
}

/// One executable for two direct, same-type Vertex texture slots. Either
/// slot can be the true null: guards and rows are invocation data, while
/// binding membership and first-use order are known from the original code.
pub fn archive_vertex_sampled_slot_split(
    analysis: &Analysis,
    sampled_limit: u32,
) -> Result<Option<Specialization>, String> {
    let Some(slots) = vertex_sampled_slot_split(analysis.program, &analysis.images) else {
        return Ok(None);
    };
    if sampled_limit < 2 {
        return Ok(None);
    }
    let mut spec = archive_shader_base_for_domain(
        analysis,
        sampled_limit,
        CanonicalSampledDomain::Float,
    )?
    .ok_or_else(|| "source image uses are not eligible for canonical sampled layout".to_string())?;
    // The eligibility check above admits only ordinary noncomparison D2 TEX.
    let color = &spec.images[0];
    spec.images = slots
        .into_iter()
        .enumerate()
        .map(|(index, handle)| ImageBinding {
            binding: color.binding + index as u32,
            instructions: analysis
                .images
                .iter()
                .filter(|usage| usage.handle == handle)
                .map(|usage| usage.instruction)
                .collect(),
            ..color.clone()
        })
        .collect();
    Ok(Some(spec))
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
    optimizer::verify()?;
    Ok(artifact_store::key(source, &canonical))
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
    pub shader_fma: FmaFeatures,
    pub denorm_flush_32: bool,
    pub dynamic_texture_offsets: bool,
    /// Dynamic vertex input without validation layers lets RADV lower all 32-bit
    /// vertex inputs identically, so Vertex SPIR-V needs no format specialization.
    pub canonical_vertex_inputs: bool,
}

impl NativeDeviceSpecialization {
    pub fn runtime_sampled_stage(stage: Stage) -> bool {
        matches!(
            stage,
            Stage::Vertex | Stage::Fragment | Stage::Task | Stage::Mesh | Stage::Compute
        )
    }

    pub fn project(
        self,
        source: &Source,
        mut spec: Specialization,
    ) -> Result<Specialization, Error> {
        let info = source.info()?;
        if info.stage == Stage::Vertex && self.canonical_vertex_inputs {
            spec.inputs.clear();
        }
        spec.subgroup_size = self.subgroup_size;
        spec.preserved_float16 = self.preserved_float16;
        spec.shader_fma = self.shader_fma;
        spec.denorm_flush_32 = self.denorm_flush_32;
        spec.dynamic_texture_offsets = self.dynamic_texture_offsets;
        spec.runtime_sampled_images = self.sampled_limit != 0
            && Self::runtime_sampled_stage(info.stage)
            && spec.images.iter().any(|b| b.runtime_array(true))
            && spec
                .images
                .iter()
                .filter(|b| b.kind == ImageKind::Sampled)
                .map(|b| {
                    if b.count == RUNTIME_SAMPLED_COUNT {
                        1u64
                    } else {
                        u64::from(b.count)
                    }
                })
                .sum::<u64>()
                <= u64::from(self.sampled_limit);
        spec.fault_capture = false;
        spec.fault_reporting = fault_reporting_enabled(&source.identity());
        spec.vulkan_memory_model = self.vulkan_memory_model && info.stage == Stage::Compute;
        spec.cooperative_matrix = self.cooperative_matrix
            && self.subgroup_size == 32
            && info.stage == Stage::Compute
            && info.local_size[0].is_multiple_of(32)
            && source.has_compute_hmma()?;
        Ok(spec)
    }
}

enum FaultSources {
    None,
    All,
    Selected(Vec<[u8; 32]>),
}

fn fault_reporting_enabled(source: &[u8; 32]) -> bool {
    static SELECTION: std::sync::OnceLock<FaultSources> = std::sync::OnceLock::new();
    let selection = SELECTION.get_or_init(|| {
        let raw = std::env::var("ZELDA_NVN_FAULT_SOURCES").unwrap_or_default();
        let mut tokens = raw.split_whitespace().peekable();
        if tokens.next_if_eq(&"all").is_some() {
            return FaultSources::All;
        }
        let mut keys = Vec::new();
        for hex in tokens {
            if keys.len() == 256 || !hex.is_ascii() || hex.len() != 64 {
                continue;
            }
            let mut key = [0u8; 32];
            let mut ok = true;
            for (i, byte) in key.iter_mut().enumerate() {
                match u8::from_str_radix(&hex[2 * i..2 * i + 2], 16) {
                    Ok(value) => *byte = value,
                    Err(_) => {
                        ok = false;
                        break;
                    }
                }
            }
            if ok && !keys.contains(&key) {
                keys.push(key);
            }
        }
        if keys.is_empty() {
            FaultSources::None
        } else {
            FaultSources::Selected(keys)
        }
    });
    match selection {
        FaultSources::None => false,
        FaultSources::All => true,
        FaultSources::Selected(keys) => keys.contains(source),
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

pub fn verify_optimizer() -> Result<(), CompileFailure> {
    optimizer::verify()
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

    /// Compilation alone is not evidence of live guest demand.
    pub fn compile(
        &mut self,
        source: &Source,
        specialization: &Specialization,
    ) -> Result<Arc<Artifact>, CompileFailure> {
        self.remember(source)?;
        self.compile_retained_source(source, specialization)
    }

    /// Archive admission already retained the exact source and checked its
    /// producer pairing. Do not manufacture a live native-identity link.
    pub fn compile_retained_source(
        &mut self,
        source: &Source,
        specialization: &Specialization,
    ) -> Result<Arc<Artifact>, CompileFailure> {
        self.compile_remembered(source, specialization)
            .map(|(_, artifact)| artifact)
    }

    /// Retain the actual address-free request before its first cold attempt.
    /// This is not an artifact/PSO success receipt. Workers stay transient.
    pub fn remember_live_request(
        &mut self,
        source: &Source,
        specialization: &Specialization,
    ) -> Result<Option<[u8; 32]>, CompileFailure> {
        if !self.artifacts.transient() && source.info()?.stage != Stage::Compute {
            self.remember(source)?;
            return self.remember_graphics_request(source, specialization);
        }
        Ok(None)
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
