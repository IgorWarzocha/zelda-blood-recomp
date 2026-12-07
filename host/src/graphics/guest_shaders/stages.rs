//! Prepare ABI v5 direct-heap native stages from ordered procedure invocations.
use super::{
    banks::{BufferOwners, BufferProof},
    compilation::{Pending, Selection},
    resident::{CapturedStorage, Operands, SceneSlot},
    roots,
    startup::ShaderCaps,
    *,
};
use crate::graphics::{
    guest_memory::{DescriptorPool, ReadResources, TextureUsage},
    native_backend::Preparation,
};
use nvn::abi as vk;
use smallvec::SmallVec;
use std::sync::{Arc, Mutex, RwLock, Weak, atomic::Ordering::Relaxed};

mod packets;
pub(in crate::graphics) use packets::{StageInvocation, StageInvocationRequest, StagePackets};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct RootWords {
    pub flags: u32,
    pub alpha_reference: u32,
    pub first_mesh_group: u32,
    pub image_pool_base: u32,
    pub image_pool_count: u32,
    pub sampler_pool_base: u32,
    pub sampler_pool_count: u32,
    pub tic_meta: u64,
    pub tsc_policy: u64,
}

impl RootWords {
    pub(in crate::graphics) fn with_pools(
        mut self,
        textures: Option<&DescriptorPool>,
        samplers: Option<&DescriptorPool>,
        device: &nvn::Preparation,
    ) -> Result<Self, BootFault> {
        if let Some(pool) = textures {
            self.image_pool_base = pool.direct_base();
            self.image_pool_count = pool.count();
            self.tic_meta = pool.ensure_sideband(device)?;
        }
        if let Some(pool) = samplers {
            self.sampler_pool_base = pool.direct_base();
            self.sampler_pool_count = pool.count();
            self.tsc_policy = pool.ensure_sideband(device)?;
        }
        Ok(self)
    }
}

struct StorageHandleSlot {
    binding: u32,
    bank: u8,
    byte: u32,
    write: bool,
}

pub(super) struct StageProgram {
    pub(super) analysis: Arc<n::Analysis>,
    banks: banks::program::Program,
    windows: roots::AccessProgram,
    user_cbuf_extents: SmallVec<[(u8, u32); 6]>,
    user_cbuf_mask: u32,
    pub(super) scene_stage: Option<n::ScenePostprocessStage>,
    pub(super) scene_origin_reader: bool,
    has_storage_images: bool,
}

impl StageProgram {
    fn new(source: &Arc<n::Source>, analysis: Arc<n::Analysis>) -> Result<Self, BootFault> {
        let banks = banks::program::Program::new(&analysis)?;
        let windows = roots::AccessProgram::new(&analysis);
        let scene_stage = source.scene_postprocess_stage().map_err(fault)?;
        let scene_origin_reader = analysis.program.stage == n::Stage::Fragment
            && source.original_identity().map_err(fault)? == scene::ORIGIN_SOURCE;
        let user_cbuf_end: u8 = match analysis.program.stage {
            n::Stage::Geometry => 18,
            _ => 17,
        };
        let mut user_cbuf_extents = SmallVec::new();
        let mut user_cbuf_mask = 0u32;
        for used in &analysis.native_constants {
            if used.bank >= 3 && used.bank < user_cbuf_end && used.minimum_bytes != 0 {
                user_cbuf_extents.push((used.bank, used.minimum_bytes));
                user_cbuf_mask |= 1u32 << used.bank;
            }
        }
        let has_storage_images = analysis
            .images
            .iter()
            .any(|usage| usage.kind == n::ImageKind::Storage);
        Ok(Self {
            analysis,
            banks,
            windows,
            user_cbuf_extents,
            user_cbuf_mask,
            scene_stage,
            scene_origin_reader,
            has_storage_images,
        })
    }
}

enum CachedProduct {
    Pending(Weak<Pending>),
    Ready {
        artifact: Weak<n::Artifact>,
        receipt: Option<n::ArtifactUse>,
        link: Arc<StageLink>,
    },
}

impl CachedProduct {
    fn lend(&self) -> Option<Selection> {
        match self {
            Self::Pending(pending) => Some(Selection::Pending(pending.upgrade()?)),
            Self::Ready {
                artifact,
                receipt,
                link,
            } => Some(Selection::Ready((
                artifact.upgrade()?,
                link.clone(),
                *receipt,
            ))),
        }
    }

    fn ready(
        artifact: &Arc<n::Artifact>,
        link: &Arc<StageLink>,
        receipt: Option<n::ArtifactUse>,
    ) -> Self {
        Self::Ready {
            artifact: Arc::downgrade(artifact),
            link: link.clone(),
            receipt,
        }
    }
}

struct CanonicalEntry {
    caps: ShaderCaps,
    constant_policy: (u32, u32),
    spec: Arc<n::Specialization>,
    storage_slots: Arc<[StorageHandleSlot]>,
    product: CachedProduct,
    touched_epoch: std::sync::atomic::AtomicU64,
}

pub(in crate::graphics) struct StageTemplate {
    pub(super) source: Arc<n::Source>,
    graphics: Option<Arc<GraphicsInterface>>,
    pub(super) program: Arc<StageProgram>,
    executables: RwLock<SmallVec<[CanonicalEntry; 4]>>,
}

impl StageTemplate {
    fn qualifies(
        &self,
        source: &Arc<n::Source>,
        graphics: Option<&Arc<GraphicsInterface>>,
    ) -> bool {
        Arc::ptr_eq(&self.source, source)
            && match (&self.graphics, graphics) {
                (None, None) => true,
                (Some(a), Some(b)) => {
                    Arc::ptr_eq(a, b) || a.same_stage(b, self.program.analysis.program.stage)
                }
                _ => false,
            }
    }

    pub(in crate::graphics) fn scene_origin_reader(&self) -> bool {
        self.program.scene_origin_reader
    }

    pub(super) fn promote(
        &self,
        pending: &Arc<Pending>,
        artifact: &Arc<n::Artifact>,
        link: &Arc<StageLink>,
        receipt: Option<n::ArtifactUse>,
        touch_epoch: u64,
    ) {
        let mut guard = self.executables.write().unwrap();
        if let Some(entry) = guard.iter_mut().find(|entry| {
            matches!(&entry.product, CachedProduct::Pending(owner) if owner.as_ptr() == Arc::as_ptr(pending))
        }) {
            entry.product = CachedProduct::ready(artifact, link, receipt);
            entry.touched_epoch.store(touch_epoch, Relaxed);
        }
    }

    fn canonical_executable(
        &self,
        compilation: &Mutex<Compilation>,
        touch_epoch: &AtomicU64,
        constant_policy: (u32, u32),
        caps: &nvn::GpuCaps,
    ) -> Result<Option<(Selection, Arc<n::Specialization>, Arc<[StorageHandleSlot]>)>, BootFault>
    {
        let device = ShaderCaps::from(caps);
        let epoch = touch_epoch.load(Relaxed);
        {
            let guard = self.executables.read().unwrap();
            if let Some(entry) = guard
                .iter()
                .find(|e| e.caps == device && e.constant_policy == constant_policy)
                && let Some(product) = entry.product.lend()
            {
                let needs_touch = matches!(product, Selection::Ready((_, _, Some(_))))
                    && entry.touched_epoch.load(Relaxed) != epoch
                    && entry.touched_epoch.swap(epoch, Relaxed) != epoch;
                let spec = entry.spec.clone();
                let slots = entry.storage_slots.clone();
                drop(guard);
                if needs_touch && let Selection::Ready((artifact, _, Some(receipt))) = &product {
                    compilation
                        .lock()
                        .map_err(fault)?
                        .compiler
                        .touch_artifact(*receipt, artifact);
                }
                return Ok(Some((product, spec, slots)));
            }
        }
        let sampled_limit = if caps.null_descriptor {
            device.sampled_limit
        } else {
            0
        };
        let Some(mut spec) = canonical_spec(&self.program.analysis, sampled_limit)? else {
            return Ok(None);
        };
        spec.readonly_constant_banks = constant_policy.0;
        spec.qualified_constant_banks = constant_policy.1;
        if let Some(graphics) = &self.graphics {
            graphics.specialize(self.program.analysis.program.stage, &mut spec);
        }
        let spec = device.specialize(&self.source, spec)?;
        let storage_slots: Arc<[StorageHandleSlot]> =
            extract_storage_slots(&self.program.analysis, &spec).into();
        let spec = Arc::new(spec);
        let (selected, epoch) = {
            let mut guard = compilation.lock().map_err(fault)?;
            let selected = guard.request(&self.source, (*spec).clone())?;
            let epoch = touch_epoch.fetch_add(1, Relaxed) + 1;
            (selected, epoch)
        };
        let product = match &selected {
            Selection::Pending(pending) => CachedProduct::Pending(Arc::downgrade(pending)),
            Selection::Ready((artifact, link, receipt)) => {
                CachedProduct::ready(artifact, link, *receipt)
            }
        };
        let mut guard = self.executables.write().unwrap();
        guard.retain(|e| {
            !(e.caps == device && e.constant_policy == constant_policy)
                && e.product.lend().is_some()
        });
        if guard.len() >= 16 {
            guard.pop();
        }
        guard.insert(
            0,
            CanonicalEntry {
                caps: device,
                constant_policy,
                spec: spec.clone(),
                storage_slots: storage_slots.clone(),
                product,
                touched_epoch: std::sync::atomic::AtomicU64::new(epoch),
            },
        );
        Ok(Some((selected, spec, storage_slots)))
    }
}

fn canonical_spec(
    analysis: &n::Analysis,
    sampled_limit: u32,
) -> Result<Option<n::Specialization>, BootFault> {
    if let Some(spec) = n::archive_shader_fixed(analysis, sampled_limit).map_err(fault)? {
        return Ok(Some(spec));
    }
    n::archive_shader_base_for_domain(analysis, sampled_limit, n::CanonicalSampledDomain::Float)
        .map_err(fault)
}

fn extract_storage_slots(
    analysis: &n::Analysis,
    spec: &n::Specialization,
) -> Vec<StorageHandleSlot> {
    let mut out = Vec::new();
    for binding in spec
        .images
        .iter()
        .filter(|b| b.kind == n::ImageKind::Storage)
    {
        for pc in &binding.instructions {
            if let Ok(idx) = analysis.images.binary_search_by_key(pc, |u| u.instruction)
                && let n::ImageHandle::Constant { bank, byte } = analysis.images[idx].handle
            {
                out.push(StorageHandleSlot {
                    binding: binding.binding,
                    bank,
                    byte,
                    write: binding.access & n::ACCESS_WRITE != 0,
                });
                break;
            }
        }
    }
    out
}

fn capture_storage_bindings(
    source: &n::Source,
    slots: &[StorageHandleSlot],
    banks: &Banks,
    launch: Launch,
    textures: Option<&DescriptorPool>,
    resources: &ReadResources,
    device: &mut Preparation,
) -> Result<SmallVec<[CapturedStorage; 4]>, BootFault> {
    let mut out = SmallVec::new();
    if slots.is_empty() {
        return Ok(out);
    }
    let pool = textures.ok_or_else(|| fault("NVN storage image draw lacks a texture pool"))?;
    for slot in slots {
        let tic = banks
            .word(source, launch, slot.bank, slot.byte)
            .ok_or_else(|| fault("NVN storage image slot lacks a captured C0 handle"))?;
        let texture = resources
            .texture_descriptor(pool, tic, true)?
            .ok_or_else(|| fault(("unregistered NVN storage image TIC", tic)))?;
        let prepared = texture.prepare_view(TextureUsage::Storage)?;
        let view = prepared.realize_prepared(device)?;
        out.push(CapturedStorage {
            binding: slot.binding,
            tic,
            write: slot.write,
            view,
        });
    }
    Ok(out)
}

fn capture_scene_slots(
    source: &n::Source,
    analysis: &n::Analysis,
    spec: &n::Specialization,
    banks: &Banks,
    launch: Launch,
    storage: &[CapturedStorage],
    textures: Option<&DescriptorPool>,
    resources: &ReadResources,
    device: &mut Preparation,
) -> Result<Box<[SceneSlot]>, BootFault> {
    let mut slots: Vec<SceneSlot> = Vec::new();
    let mut seen: SmallVec<[(u32, u32, bool); 16]> = SmallVec::new();
    let mut binding_counts: SmallVec<[(u32, u32); 8]> = SmallVec::new();
    let mut next_element = |binding: u32| -> u32 {
        if let Some((_, count)) = binding_counts.iter_mut().find(|(b, _)| *b == binding) {
            let elem = *count;
            *count += 1;
            elem
        } else {
            binding_counts.push((binding, 1));
            0
        }
    };
    for s in storage {
        seen.push((s.binding, s.tic, true));
        let element = next_element(s.binding);
        slots.push(SceneSlot {
            tic: s.tic,
            binding: s.binding,
            element,
            storage: true,
            write: s.write,
            view: Some(s.view.clone()),
        });
    }
    for usage in &analysis.images {
        if usage.kind == n::ImageKind::Storage
            || analysis
                .metadata_queries
                .binary_search(&usage.instruction)
                .is_ok()
        {
            continue;
        }
        let n::ImageHandle::Constant { bank, byte } = usage.handle else {
            continue;
        };
        let Some(word) = banks.word(source, launch, bank, byte) else {
            continue;
        };
        let tic = word & ((1 << 20) - 1);
        let binding = spec
            .images
            .iter()
            .find(|b| {
                b.kind == n::ImageKind::Sampled && b.instructions.contains(&usage.instruction)
            })
            .map_or(0, |b| b.binding);
        if seen.contains(&(binding, tic, false)) {
            continue;
        }
        seen.push((binding, tic, false));
        let view = if let Some(pool) = textures
            && tic < pool.count()
            && let Some(texture) = resources.texture_descriptor(pool, tic, false)?
            && texture.descriptor_target() != 10
        {
            let prepared = texture.prepare_view(TextureUsage::Sampled)?;
            Some(prepared.realize_prepared(device)?)
        } else {
            None
        };
        let element = next_element(binding);
        slots.push(SceneSlot {
            tic,
            binding,
            element,
            storage: false,
            write: false,
            view,
        });
    }
    Ok(slots.into_boxed_slice())
}

fn fallback_noncanonical(
    template: &StageTemplate,
    compilation: &Mutex<Compilation>,
    touch_epoch: &AtomicU64,
    constant_policy: (u32, u32),
    banks: &Banks,
    launch: Launch,
    textures: Option<&DescriptorPool>,
    resources: &ReadResources,
    device: &mut Preparation,
) -> Result<
    (
        Selection,
        Arc<n::Specialization>,
        SmallVec<[CapturedStorage; 4]>,
    ),
    BootFault,
> {
    let analysis = &template.program.analysis;
    let stage = analysis.program.stage;
    let base = stage.native_index() as u32 * n::IMAGE_BINDING_STRIDE;
    let mut images: Vec<n::ImageBinding> = Vec::new();
    let mut storage = SmallVec::new();
    let mut needs_sampler = false;

    for &usage in &analysis.images {
        if analysis
            .metadata_queries
            .binary_search(&usage.instruction)
            .is_ok()
        {
            continue;
        }
        let n::ImageHandle::Constant { bank, byte } = usage.handle else {
            return Err(fault("non-canonical shader with dynamic image handle"));
        };
        let word = banks
            .word(&template.source, launch, bank, byte)
            .ok_or_else(|| fault("non-canonical shader missing image handle word"))?;
        let is_storage = usage.kind == n::ImageKind::Storage;
        let tic = if is_storage {
            word
        } else {
            word & ((1 << 20) - 1)
        };
        let pool = textures.ok_or_else(|| fault("non-canonical shader lacks texture pool"))?;
        let texture = resources
            .texture_descriptor(pool, tic, is_storage)?
            .ok_or_else(|| fault(("non-canonical shader unregistered TIC", tic)))?;
        let tex_usage = if is_storage {
            TextureUsage::Storage
        } else {
            TextureUsage::Sampled
        };
        let prepared = texture.prepare_view(tex_usage)?;
        let view = prepared.realize_prepared(device)?;
        let info = prepared.info();
        use n::ImageShape as I;
        use vk::ImageViewType as V;
        let (shape, arrayed) = match info.kind {
            V::TYPE_1D => (I::D1, false),
            V::TYPE_1D_ARRAY => (I::D1, true),
            V::TYPE_2D => (I::D2, false),
            V::TYPE_2D_ARRAY => (I::D2, true),
            V::TYPE_3D => (I::D3, false),
            V::CUBE => (I::Cube, false),
            V::CUBE_ARRAY => (I::Cube, true),
            other => return Err(fault(("unsupported native image view", other))),
        };
        let depth = info.aspects.contains(vk::ImageAspectFlags::DEPTH);
        let component = if info.aspects == vk::ImageAspectFlags::STENCIL {
            n::Scalar::Uint
        } else {
            graphics::scalar(info.format)
        };
        let format = if is_storage {
            info.format.as_raw() as u32
        } else {
            0
        };
        if !is_storage && !matches!(usage.opcode, 0xb66 | 0xf66 | 0x367 | 0xb6f | 0x370) {
            needs_sampler = true;
        }
        if let Some(existing) = images.iter_mut().find(|b| {
            b.kind == usage.kind
                && b.shape == shape
                && b.arrayed == arrayed
                && b.component == component
                && b.depth == depth
                && b.format == format
                && (!is_storage
                    || storage
                        .iter()
                        .any(|s: &CapturedStorage| s.binding == b.binding && s.tic == tic))
        }) {
            if existing.instructions.last() != Some(&usage.instruction) {
                existing.instructions.push(usage.instruction);
            }
            existing.access |= usage.access;
            if is_storage
                && let Some(s) = storage.iter_mut().find(|s| s.binding == existing.binding)
            {
                s.write |= usage.access & n::ACCESS_WRITE != 0;
            }
        } else {
            let binding = base + images.len() as u32;
            images.push(n::ImageBinding {
                binding,
                count: 1,
                kind: usage.kind,
                shape,
                component,
                arrayed,
                multisampled: texture.desc.samples > 1,
                depth,
                format,
                access: usage.access,
                instructions: vec![usage.instruction],
                texel_swizzle: [2, 3, 4, 5],
            });
            if is_storage {
                storage.push(CapturedStorage {
                    binding,
                    tic,
                    write: usage.access & n::ACCESS_WRITE != 0,
                    view,
                });
            }
        }
    }

    let samplers = needs_sampler
        .then(|| n::SamplerBinding {
            binding: base + 255,
            count: 2,
            address_modes: vec![[7; 3]; 2],
        })
        .into_iter()
        .collect();
    let mut spec = n::Specialization {
        readonly_constant_banks: constant_policy.0,
        qualified_constant_banks: constant_policy.1,
        images,
        samplers,
        ..Default::default()
    };
    if let Some(graphics) = &template.graphics {
        graphics.specialize(stage, &mut spec);
    }
    let spec = ShaderCaps::from(device.caps()).specialize(&template.source, spec)?;
    let spec = Arc::new(spec);
    let selected = {
        let mut guard = compilation.lock().map_err(fault)?;
        let selected = guard.request(&template.source, (*spec).clone())?;
        touch_epoch.fetch_add(1, Relaxed);
        selected
    };
    Ok((selected, spec, storage))
}

#[derive(Default)]
struct SiteState {
    banks: banks::program::CapturedBanks,
    buffer_proof: Option<BufferProof>,
    windows: Option<Arc<[roots::Window]>>,
    window_buf: roots::WindowBuf,
}

#[derive(Clone, Default)]
pub(in crate::graphics) struct StageSite(Arc<Mutex<SiteState>>);

impl StageSite {
    fn capture(
        &self,
        program: &StageProgram,
        bindings: &dyn BindingRead,
        launch: Launch,
    ) -> Result<(Arc<Banks>, Arc<[roots::Window]>), BootFault> {
        let mut state = self.0.lock().unwrap();
        let (banks, _) = state.banks.capture(&program.banks, bindings, launch)?;
        let windows = if program.windows.owner_mask() == 0 {
            roots::empty_windows()
        } else {
            let owners = BufferOwners::new(bindings, program.windows.owner_mask());
            if let (Some(proof), Some(retained)) = (&state.buffer_proof, &state.windows)
                && owners.matches(proof)
            {
                retained.clone()
            } else {
                let SiteState {
                    buffer_proof,
                    windows,
                    window_buf,
                    ..
                } = &mut *state;
                if let Some(proof) = buffer_proof {
                    owners.retain_into(proof);
                } else {
                    *buffer_proof = Some(owners.retain());
                }
                program.windows.capture_windows(&owners, window_buf);
                let captured = if let Some(prev) = windows.as_ref()
                    && prev.as_ref() == window_buf.as_slice()
                {
                    prev.clone()
                } else if window_buf.is_empty() {
                    let empty = roots::empty_windows();
                    *windows = Some(empty.clone());
                    empty
                } else {
                    let next: Arc<[roots::Window]> = Arc::from(window_buf.as_slice());
                    *windows = Some(next.clone());
                    next
                };
                captured
            }
        };
        Ok((banks, windows))
    }
}

pub(in crate::graphics) struct StageProcedure {
    pub program: Arc<StageTemplate>,
    pub site: StageSite,
}

#[derive(Default)]
pub(in crate::graphics) struct StageProcedures {
    entries: SmallVec<[Arc<StageProcedure>; 4]>,
}

impl StageProcedures {
    pub(in crate::graphics) fn lend(
        &self,
        source: &Arc<n::Source>,
        graphics: Option<&Arc<GraphicsInterface>>,
    ) -> Option<Arc<StageProcedure>> {
        self.entries
            .iter()
            .find(|entry| entry.program.qualifies(source, graphics))
            .cloned()
    }

    pub(in crate::graphics) fn install(
        &mut self,
        program: Arc<StageTemplate>,
        _shaders: &State,
    ) -> (Arc<StageProcedure>, Option<Arc<StageProcedure>>) {
        if let Some(existing) = self
            .entries
            .iter()
            .find(|entry| Arc::ptr_eq(&entry.program, &program))
        {
            return (existing.clone(), None);
        }
        let installed = Arc::new(StageProcedure {
            program,
            site: StageSite::default(),
        });
        let retired = if self.entries.len() >= 8 {
            self.entries.pop()
        } else {
            None
        };
        self.entries.insert(0, installed.clone());
        (installed, retired)
    }

    pub(in crate::graphics) fn knows_source(&self, source: &Arc<n::Source>) -> bool {
        self.entries
            .iter()
            .any(|entry| Arc::ptr_eq(&entry.program.source, source))
    }
}

struct RegistrySource {
    owner: Weak<n::Source>,
    program: Weak<StageProgram>,
    templates: Vec<Weak<StageTemplate>>,
}

#[derive(Default)]
struct RegistryInner {
    sources: HashMap<usize, RegistrySource>,
    inserted: usize,
}

#[derive(Default)]
pub(super) struct Cache {
    inner: RwLock<RegistryInner>,
}

impl Cache {
    fn template(
        &self,
        source: Arc<n::Source>,
        graphics: Option<Arc<GraphicsInterface>>,
    ) -> Result<Arc<StageTemplate>, BootFault> {
        let stage = source.info().map_err(fault)?.stage;
        let key = Arc::as_ptr(&source) as usize;
        {
            let inner = self.inner.read().unwrap();
            if let Some(slot) = inner.sources.get(&key) {
                for template in slot.templates.iter().filter_map(Weak::upgrade) {
                    let same = match (&template.graphics, &graphics) {
                        (None, None) => true,
                        (Some(a), Some(b)) => Arc::ptr_eq(a, b) || a.same_stage(b, stage),
                        _ => false,
                    };
                    if same {
                        return Ok(template);
                    }
                }
            }
        }
        let mut inner = self.inner.write().unwrap();
        inner.inserted += 1;
        if inner.inserted >= 64 {
            inner
                .sources
                .retain(|_, source| source.owner.strong_count() != 0);
            inner.inserted = 0;
        }
        let slot = inner.sources.entry(key).or_insert_with(|| RegistrySource {
            owner: Arc::downgrade(&source),
            program: Weak::new(),
            templates: Vec::new(),
        });
        slot.templates.retain(|t| t.strong_count() != 0);
        for template in slot.templates.iter().filter_map(Weak::upgrade) {
            let same = match (&template.graphics, &graphics) {
                (None, None) => true,
                (Some(a), Some(b)) => Arc::ptr_eq(a, b) || a.same_stage(b, stage),
                _ => false,
            };
            if same {
                return Ok(template);
            }
        }
        let program = if let Some(program) = slot.program.upgrade() {
            program
        } else {
            let analysis = source.prepared_analysis().map_err(fault)?;
            let product = Arc::new(StageProgram::new(&source, analysis)?);
            slot.program = Arc::downgrade(&product);
            product
        };
        let template = Arc::new(StageTemplate {
            source,
            graphics,
            program,
            executables: Default::default(),
        });
        slot.templates.push(Arc::downgrade(&template));
        Ok(template)
    }
}

impl State {
    pub(in crate::graphics) fn stage_template(
        &self,
        source: Arc<n::Source>,
        graphics: Option<Arc<GraphicsInterface>>,
    ) -> Result<Arc<StageTemplate>, BootFault> {
        self.recipes.template(source, graphics)
    }

    pub(in crate::graphics) fn has_fragment_product(&self, source: &n::Source) -> bool {
        let identity = source.identity();
        thread_local! {
            static KNOWN_COMPILED: std::cell::RefCell<platform::fast_hash::FastHashSet<[u8; 32]>> =
                std::cell::RefCell::new(platform::fast_hash::FastHashSet::default());
        }
        if KNOWN_COMPILED.with(|cell| cell.borrow().contains(&identity)) {
            return true;
        }
        let compilation = self.compilation.lock().unwrap();
        let has = compilation.products.get(&identity).is_some_and(|products| {
            products
                .iter()
                .any(|product| product.artifact.strong_count() != 0)
        });
        drop(compilation);
        if has {
            KNOWN_COMPILED.with(|cell| {
                let mut set = cell.borrow_mut();
                if set.len() < 4096 {
                    set.insert(identity);
                }
            });
        }
        has
    }

    pub(in crate::graphics) fn preview_fragment(
        &self,
        procedure: &StageProcedure,
        launch: Launch,
        gpu: &nvn::GpuCaps,
    ) {
        let template = &procedure.program;
        let program = &template.program;
        let analysis = &program.analysis;
        if analysis.program.stage != n::Stage::Fragment {
            return;
        }
        let caps = ShaderCaps::from(gpu);
        let sampled_limit = if gpu.null_descriptor {
            caps.sampled_limit
        } else {
            0
        };
        let Ok(Some(mut spec)) = canonical_spec(analysis, sampled_limit) else {
            return;
        };
        let (readonly, qualified) = program.banks.policy.project(launch, gpu);
        spec.readonly_constant_banks = readonly;
        spec.qualified_constant_banks = qualified;
        if let Some(interface) = &template.graphics {
            interface.specialize(n::Stage::Fragment, &mut spec);
        }
        let Ok(spec) = caps.specialize(&template.source, spec) else {
            return;
        };
        if let Ok(request) = n::ExecutableRequest::new(template.source.clone(), spec) {
            self.shader_lead.fragment(request);
        }
    }

    pub(in crate::graphics) fn capture_template(
        &self,
        template: &Arc<StageTemplate>,
        device: &mut Preparation,
        resources: &ReadResources,
        input: StageInvocationRequest<'_>,
    ) -> Result<StageInvocation, BootFault> {
        let program = &template.program;
        let (banks, windows) = input.site.capture(program, input.bindings, input.launch)?;
        let (readonly, base_qualified) = program.banks.policy.project(input.launch, device.caps());
        let user_mask = program.user_cbuf_mask;
        let valid_users = if base_qualified & user_mask != 0 {
            resident::user_banks_qualified(&banks, &program.user_cbuf_extents, device)
        } else {
            0
        };
        let qualified = (base_qualified & !user_mask) | (base_qualified & valid_users);
        let constant_policy = (readonly, qualified);

        let (executable, spec, storage) = if let Some((executable, spec, storage_slots)) = template
            .canonical_executable(
                &self.compilation,
                &self.artifact_touch_epoch,
                constant_policy,
                device.caps(),
            )? {
            let storage = if program.has_storage_images {
                capture_storage_bindings(
                    &template.source,
                    &storage_slots,
                    &banks,
                    input.launch,
                    input.textures,
                    resources,
                    device,
                )?
            } else {
                SmallVec::new()
            };
            (executable, spec, storage)
        } else {
            fallback_noncanonical(
                template,
                &self.compilation,
                &self.artifact_touch_epoch,
                constant_policy,
                &banks,
                input.launch,
                input.textures,
                resources,
                device,
            )?
        };

        let scene_slots = if program.scene_stage.is_some() {
            Some(capture_scene_slots(
                &template.source,
                &program.analysis,
                &spec,
                &banks,
                input.launch,
                &storage,
                input.textures,
                resources,
                device,
            )?)
        } else {
            None
        };

        Ok(StageInvocation::new(
            template.clone(),
            executable,
            Operands {
                banks,
                windows,
                storage,
                scene_slots,
            },
            input.words,
            input.launch,
            program.banks.packet_plan().slots,
        ))
    }
}
