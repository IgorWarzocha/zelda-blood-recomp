//! Compile-time typed groups and their ordered live descriptor elements.
use super::pools::{Candidate, Catalogues, CheckedView, Pools, ViewRequest};
use super::*;
use crate::graphics::guest_memory::DescriptorWitness;
use nvn::metadata::{arc, tree};
use platform::fast_hash::FastHashMap;
use smallvec::SmallVec;
use std::collections::BTreeMap;
mod directory_map;
mod rows;
mod sampler_uses;
mod storage_slots;
pub(super) use directory_map::Directories;
use directory_map::DirectoryMap;
use rows::Rows;
pub(super) use rows::{CatalogueRows, PackedRows, RowPage, SamplerRows};

const TIC_MASK: u32 = (1 << 20) - 1;

pub(super) fn consumes_sampler(usage: n::ImageUse) -> bool {
    usage.kind == n::ImageKind::Sampled
        && !matches!(usage.opcode, 0xb66 | 0xf66 | 0x367 | 0xb6f | 0x370)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct ImageClass {
    pub shape: n::ImageShape,
    pub component: n::Scalar,
    pub arrayed: bool,
    pub multisampled: bool,
    pub depth: bool,
    pub format: u32,
    pub texel_swizzle: [u8; 4],
}

impl ImageClass {
    pub fn group(mut self, kind: n::ImageKind) -> Self {
        if kind == n::ImageKind::Sampled && self.shape != n::ImageShape::Buffer {
            self.format = 0;
        }
        self
    }

    fn matches(self, usage: n::ImageUse) -> bool {
        use n::ImageShape::*;
        let Some(dim) = usage.dimension_hint() else {
            return true;
        };
        if usage.kind == n::ImageKind::Storage {
            return matches!(
                (dim, self.shape, self.arrayed),
                (0, Buffer, false)
                    | (1, D1, false)
                    // NAK ImageDim: 2 is a 1D array, addressed as x then layer.
                    | (2, D1, true)
                    | (3, D2, false)
                    | (4, D2, true)
                    | (5, D3, false)
            );
        }
        if matches!(usage.opcode, 0xb66 | 0xf66 | 0x367) && dim == 0 {
            return !self.arrayed && matches!(self.shape, D1 | Buffer);
        }
        matches!(
            (dim, self.shape, self.arrayed),
            (0, D1, false)
                | (1, D2, false)
                | (2, D3, false)
                | (3, Cube, false)
                | (4, D1, true)
                | (5, D2, true)
                | (6, Buffer, false)
                | (7, Cube, true)
        )
    }
    fn accepts(self, usage: n::ImageUse) -> Option<Self> {
        if !self.matches(usage) {
            return None;
        }
        let grouped = self.group(usage.kind);
        let spec = n::ImageBinding {
            binding: 0,
            count: 0,
            kind: usage.kind,
            shape: grouped.shape,
            component: grouped.component,
            arrayed: grouped.arrayed,
            multisampled: grouped.multisampled,
            depth: grouped.depth,
            format: grouped.format,
            access: 0,
            instructions: Vec::new(),
            texel_swizzle: grouped.texel_swizzle,
        };
        usage.accepts_binding(&spec).then_some(grouped)
    }
}

pub(super) struct Group<V> {
    pub declaration: n::ImageBinding,
    pub elements: Rows<V>,
    class: ImageClass,
    pub null: bool,
    sampler_views: std::sync::OnceLock<Arc<[sampler_uses::ViewClass]>>,
}

pub(super) struct Descriptors<V> {
    pub images: Vec<Group<V>>,
    pub samplers: Option<(u32, Arc<SamplerRows>)>,
    pub queries: Vec<QueryRow>,
    sampler_uses: sampler_uses::Uses,
}

#[derive(Clone, Copy)]
pub(super) struct QueryRow {
    pub words: [u32; 4],
    pub null_slot: Option<u64>,
}

const MAX_CANONICAL_LAYOUTS: usize = 4096;

fn canonical_layout_cached(
    source_id: [u8; 32],
    analysis: &n::Analysis,
    domain: n::CanonicalSampledDomain,
) -> Option<Arc<n::CanonicalSampledLayout>> {
    use std::sync::{OnceLock, RwLock};
    static CACHE: OnceLock<
        RwLock<FastHashMap<([u8; 32], u8), Option<Arc<n::CanonicalSampledLayout>>>>,
    > = OnceLock::new();
    let domain_key = match domain {
        n::CanonicalSampledDomain::Float => 0u8,
        n::CanonicalSampledDomain::FloatAndUint2D => 1u8,
    };
    let key = (source_id, domain_key);
    let cache = CACHE.get_or_init(|| RwLock::new(FastHashMap::default()));
    {
        let map = cache.read().unwrap();
        if let Some(hit) = map.get(&key) {
            return hit.clone();
        }
    }
    let computed = n::CanonicalSampledLayout::for_domain(analysis, domain).map(Arc::new);
    let mut map = cache.write().unwrap();
    if map.len() >= MAX_CANONICAL_LAYOUTS {
        map.clear();
    }
    map.insert(key, computed.clone());
    computed
}

pub(in crate::graphics::guest_shaders) struct WideScaffold {
    base: Descriptors<CheckedView>,
    wide_groups: SmallVec<[(usize, ViewRequest, ImageClass); 4]>,
    opaque_usages: SmallVec<[(n::ImageUse, ViewRequest); 8]>,
    matched_classes: SmallVec<[(ViewRequest, ImageClass); 8]>,
    canonical_limit: Option<u32>,
}

impl WideScaffold {
    pub(in crate::graphics::guest_shaders) fn refresh(
        &self,
        directory: &Pools<'_>,
        catalogues: &Catalogues,
        texture_witness: Option<&DescriptorWitness>,
    ) -> Result<Option<Descriptors<CheckedView>>, BootFault> {
        let mut wide_sampled: Option<Arc<[super::pools::WideGroup]>> = None;
        let mut wide_array2d: Option<Arc<[super::pools::WideGroup]>> = None;
        for &(_, request) in &self.opaque_usages {
            match request {
                ViewRequest::Sampled if wide_sampled.is_none() => {
                    wide_sampled = Some(directory.wide_sampled(
                        catalogues,
                        texture_witness,
                        ViewRequest::Sampled,
                    )?);
                }
                ViewRequest::SampledArray2D if wide_array2d.is_none() => {
                    wide_array2d = Some(directory.wide_sampled(
                        catalogues,
                        texture_witness,
                        ViewRequest::SampledArray2D,
                    )?);
                }
                _ => {}
            }
        }
        let lookup_wide = |request: ViewRequest| -> &[super::pools::WideGroup] {
            match request {
                ViewRequest::Sampled => wide_sampled.as_deref().unwrap_or(&[]),
                ViewRequest::SampledArray2D => wide_array2d.as_deref().unwrap_or(&[]),
                ViewRequest::Storage => &[],
            }
        };
        for &(usage, request) in &self.opaque_usages {
            for wide in lookup_wide(request) {
                let Some(grouped) = wide.class.accepts(usage) else {
                    continue;
                };
                if !self.matched_classes.contains(&(request, grouped)) {
                    return Ok(None);
                }
            }
        }
        let mut fresh_rows: SmallVec<[Arc<CatalogueRows<CheckedView>>; 4]> =
            SmallVec::with_capacity(self.wide_groups.len());
        for &(_, request, grouped_class) in &self.wide_groups {
            let Some(wide) = lookup_wide(request)
                .iter()
                .find(|w| w.class.group(n::ImageKind::Sampled) == grouped_class)
            else {
                return Ok(None);
            };
            fresh_rows.push(wide.rows.clone());
        }
        if let Some(limit) = self.canonical_limit {
            let mut sampled_total = 0u64;
            for (idx, group) in self.base.images.iter().enumerate() {
                if group.declaration.kind != n::ImageKind::Sampled {
                    continue;
                }
                if let Some(slot) = self.wide_groups.iter().position(|&(g, ..)| g == idx) {
                    sampled_total += fresh_rows[slot].entries.len() as u64;
                } else {
                    sampled_total += u64::from(group.declaration.count);
                }
            }
            if sampled_total > u64::from(limit) {
                return Ok(None);
            }
        }
        let mut images = Vec::with_capacity(self.base.images.len());
        for group in &self.base.images {
            let elements = match &group.elements {
                Rows::Direct(entries) => Rows::Direct(entries.clone()),
                Rows::Catalogue(rows) => Rows::Catalogue(rows.clone()),
            };
            images.push(Group {
                declaration: group.declaration.clone(),
                elements,
                class: group.class,
                null: group.null,
                sampler_views: std::sync::OnceLock::new(),
            });
        }
        let mut fresh = Descriptors {
            images,
            samplers: self.base.samplers.clone(),
            queries: self.base.queries.clone(),
            sampler_uses: self.base.sampler_uses.clone_unqualified(),
        };
        for (slot, &(group_idx, _, _)) in self.wide_groups.iter().enumerate() {
            let rows = fresh_rows[slot].clone();
            let len = rows.entries.len();
            catalogues.lend(len);
            let group = &mut fresh.images[group_idx];
            group.elements = Rows::Catalogue(rows);
            group.declaration.count = len as u32;
            if fresh.sampler_uses.has_wide(group_idx) {
                group.sampler_views();
            }
        }
        Ok(Some(fresh))
    }
}

enum ViewCache {
    Inline(SmallVec<[(u32, Candidate); 8]>),
    Map(FastHashMap<u32, Candidate>),
}

impl Default for ViewCache {
    fn default() -> Self {
        Self::Inline(SmallVec::new())
    }
}

impl ViewCache {
    fn get_or_try_insert(
        &mut self,
        id: u32,
        load: impl FnOnce() -> Result<Candidate, BootFault>,
    ) -> Result<&Candidate, BootFault> {
        enum Action {
            Inline(usize),
            Spill(FastHashMap<u32, Candidate>),
            Map,
        }
        let action = match self {
            Self::Inline(entries) => {
                if let Some(pos) = entries.iter().position(|(k, _)| *k == id) {
                    Action::Inline(pos)
                } else {
                    let value = load()?;
                    if entries.len() < 8 {
                        entries.push((id, value));
                        Action::Inline(entries.len() - 1)
                    } else {
                        let mut map = FastHashMap::with_capacity_and_hasher(16, Default::default());
                        for (k, v) in entries.drain(..) {
                            map.insert(k, v);
                        }
                        map.insert(id, value);
                        Action::Spill(map)
                    }
                }
            }
            Self::Map(map) => {
                if !map.contains_key(&id) {
                    map.insert(id, load()?);
                }
                Action::Map
            }
        };
        if let Action::Spill(map) = action {
            *self = Self::Map(map);
            let Self::Map(map) = self else { unreachable!() };
            return Ok(&map[&id]);
        }
        Ok(match (self, action) {
            (Self::Inline(entries), Action::Inline(pos)) => &entries[pos].1,
            (Self::Map(map), Action::Map) => &map[&id],
            _ => unreachable!(),
        })
    }
}

impl Descriptors<CheckedView> {
    /// Byte charges follow the immutable row owner, not each group borrowing it.
    pub(in crate::graphics::guest_shaders) fn private_bytes(&self) -> usize {
        self.sampler_uses.private_bytes()
            + self.queries.capacity() * size_of::<QueryRow>()
            + self.images.capacity() * size_of::<Group<CheckedView>>()
            + self
                .images
                .iter()
                .map(|g| {
                    g.declaration.instructions.capacity() * size_of::<u32>()
                        + if g.elements.catalogue_owner().is_none() {
                            tree::<u32, (CheckedView, u32)>(g.elements.len())
                                + g.sampler_views.get().map_or(0, arc)
                        } else {
                            0
                        }
                })
                .sum::<usize>()
    }

    pub fn select(
        source_id: [u8; 32],
        analysis: &n::Analysis,
        words: &[Option<u32>],
        directory: &Pools<'_>,
        catalogues: &Catalogues,
        witnesses: &[Option<DescriptorWitness>; 2],
        null_supported: bool,
        sampled_limit: u32,
    ) -> Result<Self, BootFault> {
        let (descriptors, _) = Self::select_with_scaffold(
            source_id,
            analysis,
            words,
            directory,
            catalogues,
            witnesses,
            null_supported,
            sampled_limit,
            false,
        )?;
        Ok(descriptors)
    }

    pub fn select_with_scaffold(
        source_id: [u8; 32],
        analysis: &n::Analysis,
        words: &[Option<u32>],
        directory: &Pools<'_>,
        catalogues: &Catalogues,
        witnesses: &[Option<DescriptorWitness>; 2],
        null_supported: bool,
        sampled_limit: u32,
        build_scaffold: bool,
    ) -> Result<(Self, Option<WideScaffold>), BootFault> {
        if !analysis.metadata_queries.is_empty() && analysis.images.len() != words.len() {
            return Err(fault("incomplete selector words for native TXQ rows"));
        }
        let stage = analysis.program.stage;
        let mut result = Self {
            images: Vec::new(),
            samplers: None,
            queries: Vec::with_capacity(analysis.metadata_queries.len()),
            sampler_uses: Default::default(),
        };
        let mut sampler_ids: SmallVec<[u32; 8]> = SmallVec::new();
        let mut opaque_samplers = false;
        let mut comparison_fallback = false;
        let mut null_sampler = false;
        let mut ordinary_sampler_zero = false;
        let mut ids = [None, None];
        let mut views = std::array::from_fn::<ViewCache, 3, _>(|_| ViewCache::default());
        let texture_witness = witnesses[0].as_ref();
        let mut queries = analysis.metadata_queries.iter().copied().peekable();
        let mut scaffold_ok =
            build_scaffold && !directory.is_compile_only() && analysis.images.len() == words.len();
        let mut opaque_usages: SmallVec<[(n::ImageUse, ViewRequest); 8]> = SmallVec::new();
        let mut matched_classes: SmallVec<[(ViewRequest, ImageClass); 8]> = SmallVec::new();
        let mut wide_class_requests: SmallVec<[(ImageClass, ViewRequest); 8]> = SmallVec::new();
        for (&usage, &word) in analysis.images.iter().zip(words) {
            if queries.next_if_eq(&usage.instruction).is_some() {
                let word =
                    word.ok_or_else(|| fault("TXQ requires its captured graphics C2 word"))?;
                let tic = word & TIC_MASK;
                let candidate = views[0]
                    .get_or_try_insert(tic, || directory.image(tic, ViewRequest::Sampled))?;
                let mut row = QueryRow {
                    words: [u32::MAX, 0, 0, 0],
                    null_slot: None,
                };
                if let Some((_, CheckedView::Image(view))) = candidate {
                    let [x, y, z] = view.query_lod0();
                    row.words = [tic, x, y, z];
                } else if null_supported
                    && word == 0
                    && let Some((_, CheckedView::NullSlot(at))) = directory.null_sample(usage)?
                {
                    // The old direct TXQ path names a null 1D view. The GPU
                    // guard owns whether TIC zero is still unregistered.
                    row.words = [u32::MAX, 0, 1, 1];
                    row.null_slot = Some(at);
                }
                result.queries.push(row);
                continue;
            }
            let request = ViewRequest::for_use(usage);
            if word.is_none()
                && usage.kind == n::ImageKind::Sampled
                && usage.access == n::ACCESS_READ
            {
                if scaffold_ok {
                    opaque_usages.push((usage, request));
                }
                for wide in directory
                    .wide_sampled(catalogues, texture_witness, request)?
                    .iter()
                {
                    let Some(group) = result.group(stage, usage, wide.class, false)? else {
                        continue;
                    };
                    if directory.is_compile_only() {
                        if !group.elements.cover_retained(&wide.rows, CheckedView::same) {
                            return Err(fault("shader lead would expand an image catalogue"));
                        }
                    } else if group.elements.cover(&wide.rows, CheckedView::same) {
                        catalogues.lend(group.elements.len());
                    }
                    if scaffold_ok {
                        if group.elements.catalogue().is_none() {
                            scaffold_ok = false;
                        } else {
                            let grouped = wide.class.group(n::ImageKind::Sampled);
                            if !matched_classes.contains(&(request, grouped)) {
                                matched_classes.push((request, grouped));
                            }
                            if let Some(&(_, prev_req)) =
                                wide_class_requests.iter().find(|&&(c, _)| c == grouped)
                            {
                                if prev_req != request {
                                    scaffold_ok = false;
                                }
                            } else {
                                wide_class_requests.push((grouped, request));
                            }
                        }
                    }
                    group.declaration.count = group.elements.len() as u32;
                    opaque_samplers |=
                        wide.class.shape != n::ImageShape::Buffer && consumes_sampler(usage);
                }
                continue;
            }
            if word.is_none() {
                scaffold_ok = false;
            }
            let direct = word.map(|word| word & TIC_MASK);
            let kind = usize::from(usage.kind == n::ImageKind::Storage);
            let view_cache = &mut views[match request {
                ViewRequest::Sampled => 0,
                ViewRequest::SampledArray2D => 1,
                ViewRequest::Storage => 2,
            }];
            let selected = match &direct {
                Some(id) => std::slice::from_ref(id),
                None => {
                    if ids[kind].is_none() {
                        ids[kind] = Some(directory.image_ids(catalogues, texture_witness)?);
                    }
                    ids[kind].as_deref().unwrap()
                }
            };
            for &id in selected {
                let candidate =
                    view_cache.get_or_try_insert(id, || directory.image(id, request))?;
                let Some((class, view)) = candidate else {
                    if null_supported
                        && word == Some(0)
                        && usage.kind == n::ImageKind::Sampled
                        && let Some((class, view)) = directory.null_sample(usage)?
                        && result.add(
                            stage,
                            usage,
                            id,
                            class,
                            &view,
                            true,
                            directory.is_compile_only(),
                        )?
                        && consumes_sampler(usage)
                    {
                        sampler_ids.push(0);
                        null_sampler = true;
                    } else if null_supported
                        && let Some(word) = word
                        && word != 0
                        && usage.kind == n::ImageKind::Sampled
                        && usage.access == n::ACCESS_READ
                        && directory.has_registered_texture(id)?
                        && let Some(fallback_class) = sampled_fallback_class(usage)
                        && result.add(
                            stage,
                            usage,
                            id,
                            fallback_class,
                            &CheckedView::NullSlot(0),
                            false,
                            directory.is_compile_only(),
                        )?
                        && consumes_sampler(usage)
                    {
                        comparison_fallback |= usage.comparison;
                        let sid = word >> 20;
                        sampler_ids.push(sid);
                        ordinary_sampler_zero |= sid == 0;
                    }
                    continue;
                };
                if !result.add(
                    stage,
                    usage,
                    id,
                    *class,
                    view,
                    false,
                    directory.is_compile_only(),
                )? {
                    // Registered TIC whose image shape/view type does not match
                    // this sampled instruction (e.g. engine 4x4 2D placeholder
                    // `tex 258` bound into a `TEX.3D`/`CUBE`/`1D` slot). Bind a
                    // robustness2 NullSampledImage of the expected shape under
                    // the real guest TIC id so slot witnesses track re-binding
                    // and sampling returns (0,0,0,1) instead of hard-faulting.
                    if null_supported
                        && let Some(word) = word
                        && usage.kind == n::ImageKind::Sampled
                        && usage.access == n::ACCESS_READ
                        && let Some(fallback_class) = sampled_fallback_class(usage)
                        && result.add(
                            stage,
                            usage,
                            id,
                            fallback_class,
                            &CheckedView::NullSlot(0),
                            false,
                            directory.is_compile_only(),
                        )?
                        && consumes_sampler(usage)
                    {
                        comparison_fallback |= usage.comparison;
                        let sid = word >> 20;
                        sampler_ids.push(sid);
                        ordinary_sampler_zero |= sid == 0;
                    }
                    continue;
                }
                if class.shape != n::ImageShape::Buffer && consumes_sampler(usage) {
                    if let Some(word) = word {
                        sampler_ids.push(word >> 20);
                        ordinary_sampler_zero |= word >> 20 == 0;
                    } else {
                        opaque_samplers = true;
                    }
                }
            }
        }
        let samplers = if opaque_samplers {
            // In this route all valid explicitly named samplers are already
            // in the directory. An unregistered ID never adds a null sampler.
            directory.wide_samplers(catalogues, witnesses[1].as_ref())?
        } else {
            sampler_ids.sort_unstable();
            sampler_ids.dedup();
            let mut entries = BTreeMap::new();
            let mut modes = Vec::with_capacity(sampler_ids.len());
            for id in sampler_ids {
                let params = match directory.sampler(id)? {
                    Some(p) => p,
                    None if id == 0 && null_sampler && !ordinary_sampler_zero => {
                        // A real VkSampler is required but a null image cannot observe it.
                        let mut p = [0u8; 44];
                        p[2..5].fill(7);
                        p[6] = 1;
                        p
                    }
                    None => continue,
                };
                modes.push(SamplerRows::modes(id, &params)?);
                entries.insert(id, params);
            }
            (!entries.is_empty()).then(|| {
                Arc::new(SamplerRows::direct(
                    entries,
                    modes,
                    directory.sampler_base(),
                    directory.sampler_count(),
                ))
            })
        };
        result.samplers = samplers
            .filter(|rows| !rows.entries.is_empty())
            .map(|rows| {
                (
                    stage.native_index() as u32 * n::IMAGE_BINDING_STRIDE + 255,
                    rows,
                )
            });
        let align = n::NativeDeviceSpecialization::runtime_sampled_stage(stage)
            && ((null_supported && sampled_limit != 0)
                || (stage == n::Stage::Compute && !analysis.needs_sampled_descriptors()));
        let domain = align
            .then(|| {
                use n::{CanonicalSampledDomain as Domain, SamplerNumeric as Numeric};
                match Numeric::for_images(result.images.iter().map(|g| &g.declaration)) {
                    Numeric::Float => Some(Domain::Float),
                    Numeric::Integer | Numeric::Mixed if stage == n::Stage::Compute => {
                        // Only an authored compute slot can admit an integer
                        // TIC. Exact live class and membership are checked below.
                        Some(Domain::Float)
                    }
                    Numeric::Mixed => Some(Domain::FloatAndUint2D),
                    _ => None,
                }
            })
            .flatten();
        let layout = domain
            .and_then(|domain| canonical_layout_cached(source_id, analysis, domain))
            // A comparison fallback can alias an existing TIC in a different
            // class, where changing binding order could affect an observer.
            .filter(|layout| !layout.preserve_site_membership || !comparison_fallback);
        let preserve_sites = layout
            .as_ref()
            .is_some_and(|layout| layout.preserve_site_membership);
        let capture = !directory.is_compile_only();
        if preserve_sites && capture {
            // Qualification follows the original candidates and their fault
            // order, not the extra unreachable branches in the executable.
            result.capture_sampler_uses(analysis, words)?;
        }
        let had_layout = layout.is_some();
        let aligned = if let Some(layout) = &layout {
            result.align_canonical_sampled(analysis, words, sampled_limit, layout)
        } else {
            false
        };
        if !preserve_sites && capture {
            result.capture_sampler_uses(analysis, words)?;
        }
        let scaffold = if scaffold_ok
            && !opaque_usages.is_empty()
            && !matched_classes.is_empty()
            && (!had_layout || aligned)
        {
            let mut wide_groups: SmallVec<[(usize, ViewRequest, ImageClass); 4]> = SmallVec::new();
            let mut all_mapped = true;
            for (idx, group) in result.images.iter().enumerate() {
                if group.elements.catalogue().is_some() {
                    let grouped = group.class.group(n::ImageKind::Sampled);
                    if let Some(&(_, request)) =
                        wide_class_requests.iter().find(|&&(c, _)| c == grouped)
                    {
                        wide_groups.push((idx, request, grouped));
                    } else {
                        all_mapped = false;
                        break;
                    }
                }
            }
            if all_mapped && wide_groups.len() == matched_classes.len() {
                let mut base_images = Vec::with_capacity(result.images.len());
                for (idx, group) in result.images.iter().enumerate() {
                    let is_wide = wide_groups.iter().any(|&(g, ..)| g == idx);
                    let elements = if is_wide {
                        Rows::empty_placeholder()
                    } else {
                        match &group.elements {
                            Rows::Direct(entries) => Rows::Direct(entries.clone()),
                            Rows::Catalogue(rows) => Rows::Catalogue(rows.clone()),
                        }
                    };
                    base_images.push(Group {
                        declaration: group.declaration.clone(),
                        elements,
                        class: group.class,
                        null: group.null,
                        sampler_views: std::sync::OnceLock::new(),
                    });
                }
                Some(WideScaffold {
                    base: Descriptors {
                        images: base_images,
                        samplers: result.samplers.clone(),
                        queries: result.queries.clone(),
                        sampler_uses: result.sampler_uses.clone_unqualified(),
                    },
                    wide_groups,
                    opaque_usages,
                    matched_classes,
                    canonical_limit: aligned.then_some(sampled_limit),
                })
            } else {
                None
            }
        } else {
            None
        };
        Ok((result, scaffold))
    }

    /// Align sampled runtime arrays to one source-owned layout for the live
    /// numeric domain. Layout selection creates no TIC or TSC membership.
    ///
    /// Empty canonical slots carry a single `NullSampledImage` with sentinel
    /// key `u32::MAX` (unreachable by any 20-bit TIC / 12-bit TSC guest handle),
    /// preserving exact original fault semantics and zero-overhead segmented
    /// upload while collapsing per-draw subsets to one offline AOT artifact key.
    fn align_canonical_sampled(
        &mut self,
        analysis: &n::Analysis,
        words: &[Option<u32>],
        sampled_limit: u32,
        canonical: &n::CanonicalSampledLayout,
    ) -> bool {
        let split = canonical
            .images
            .iter()
            .any(|b| b.kind == n::ImageKind::Storage && b.format == 0);
        let mut slots: Vec<Option<Group<CheckedView>>> =
            (0..canonical.images.len()).map(|_| None).collect();
        if split && !self.storage_slots(analysis, words, &canonical.images, &mut slots) {
            return false;
        }
        let slot = |g: &Group<CheckedView>| {
            canonical.slot_index(
                g.declaration.kind,
                g.class.shape,
                g.class.arrayed,
                g.class.component,
                g.class.depth,
            )
        };
        let images_compatible = self.images.iter().all(|g| {
            let actual = &g.declaration;
            if split && actual.kind == n::ImageKind::Storage {
                return true;
            }
            let Some(expected) = slot(g).map(|i| &canonical.images[i]) else {
                return false;
            };
            !g.null
                && actual.access == expected.access
                && actual.format == expected.format
                && actual.multisampled == expected.multisampled
                && actual.texel_swizzle == expected.texel_swizzle
                && (actual.kind == n::ImageKind::Sampled
                    || (actual.count == expected.count
                        && actual.instructions == expected.instructions))
        }) && canonical
            .images
            .iter()
            .filter(|decl| !split && decl.kind == n::ImageKind::Storage)
            .all(|decl| {
                self.images
                    .iter()
                    .any(|g| slot(g).is_some_and(|i| canonical.images[i].binding == decl.binding))
            });
        let samplers_compatible = self.samplers.as_ref().is_none_or(|(binding, rows)| {
            canonical
                .sampler
                .as_ref()
                .is_some_and(|sampler| *binding == sampler.binding)
                && rows.entries.len() <= n::MAX_RUNTIME_SAMPLER_COUNT as usize
                && rows
                    .modes
                    .iter()
                    .flatten()
                    .all(|&mode| matches!(mode, 1 | 3 | 5 | 6 | 7))
        });
        if !images_compatible || !samplers_compatible {
            return false;
        }
        if canonical.preserve_site_membership
            && self.images.iter().any(|group| {
                if split && group.declaration.kind == n::ImageKind::Storage {
                    return false;
                }
                let before = &group.declaration.instructions;
                let after = &canonical.images[slot(group).unwrap()].instructions;
                before.iter().any(|pc| after.binary_search(pc).is_err())
                    || after.iter().any(|pc| {
                        if before.binary_search(pc).is_ok() {
                            return false;
                        }
                        // A type can be listed at another site only if it
                        // cannot match there. An opaque handle gives no such
                        // proof; don't widen its original directory.
                        analysis
                            .images
                            .binary_search_by_key(pc, |u| u.instruction)
                            .ok()
                            .and_then(|i| words.get(i).copied().flatten())
                            .is_none_or(|word| group.elements.get(&(word & TIC_MASK)).is_some())
                    })
            })
        {
            return false;
        }
        // Each absent type uses one null descriptor. Do not let adding
        // these slots take the same draw onto the non-runtime-array path.
        let projected_count = self
            .images
            .iter()
            .filter(|g| g.declaration.kind == n::ImageKind::Sampled)
            .map(|g| u64::from(g.declaration.count))
            .sum::<u64>()
            + (canonical
                .images
                .iter()
                .filter(|b| b.kind == n::ImageKind::Sampled)
                .count()
                - self
                    .images
                    .iter()
                    .filter(|g| g.declaration.kind == n::ImageKind::Sampled)
                    .count()) as u64;
        if projected_count > u64::from(sampled_limit) {
            return false;
        }
        self.sampler_uses
            .reindex_groups(|index| slot(&self.images[index]).unwrap());
        for mut group in self.images.drain(..) {
            if split && group.declaration.kind == n::ImageKind::Storage {
                continue;
            }
            let slot = slot(&group).expect("checked canonical slot");
            let count = group.declaration.count;
            group.declaration.clone_from(&canonical.images[slot]);
            group.declaration.count = count;
            slots[slot] = Some(group);
        }
        self.images = canonical
            .images
            .iter()
            .zip(slots)
            .map(|(decl, existing)| {
                if let Some(group) = existing {
                    group
                } else {
                    debug_assert_eq!(decl.kind, n::ImageKind::Sampled);
                    let class = ImageClass {
                        shape: decl.shape,
                        component: decl.component,
                        arrayed: decl.arrayed,
                        multisampled: false,
                        depth: decl.depth,
                        format: 0,
                        texel_swizzle: decl.texel_swizzle,
                    };
                    // Unreachable 20-bit guest TIC sentinel: never matches any
                    // real handle (0..=0xfffff), preserves exact fault path.
                    let elements = Rows::canonical_null();
                    Group {
                        declaration: decl.clone(),
                        elements,
                        class,
                        null: false,
                        sampler_views: Default::default(),
                    }
                }
            })
            .collect();
        if self.samplers.is_none()
            && let Some(sampler) = &canonical.sampler
        {
            let mut params = [0u8; 44];
            params[2..5].fill(7);
            params[6] = 1;
            let mut entries = BTreeMap::new();
            entries.insert(u32::MAX, params);
            let rows = Arc::new(SamplerRows::direct(entries, vec![[7; 3]], 0, 0));
            self.samplers = Some((sampler.binding, rows));
        }
        true
    }
}

impl<V: Clone> Descriptors<V> {
    fn add(
        &mut self,
        stage: n::Stage,
        usage: n::ImageUse,
        id: u32,
        class: ImageClass,
        view: &V,
        null: bool,
        compile_only: bool,
    ) -> Result<bool, BootFault> {
        let Some(group) = self.group(stage, usage, class, null)? else {
            return Ok(false);
        };
        if compile_only
            && group.elements.catalogue().is_some()
            && group
                .elements
                .get(&id)
                .is_none_or(|(_, access)| *access & usage.access != usage.access)
        {
            return Err(fault(
                "shader lead would expand a direct image row into a catalogue",
            ));
        }
        group.elements.insert(id, usage.access, view);
        group.declaration.count = group.elements.len() as u32;
        Ok(true)
    }

    fn group(
        &mut self,
        stage: n::Stage,
        usage: n::ImageUse,
        class: ImageClass,
        null: bool,
    ) -> Result<Option<&mut Group<V>>, BootFault> {
        if !class.matches(usage) {
            return Ok(None);
        }
        let class = class.group(usage.kind);
        let mut spec = n::ImageBinding {
            binding: 0,
            count: 0,
            kind: usage.kind,
            shape: class.shape,
            component: class.component,
            arrayed: class.arrayed,
            multisampled: class.multisampled,
            depth: class.depth,
            // Sampled VkImageViews own the actual format and channel mapping.
            // Copy the grouping type, not the format of the first live view.
            format: class.format,
            access: 0,
            instructions: Vec::new(),
            texel_swizzle: class.texel_swizzle,
        };
        if !usage.accepts_binding(&spec) {
            return Ok(None);
        }
        let group = if let Some(i) = self
            .images
            .iter()
            .position(|g| g.null == null && g.class == class && g.declaration.kind == spec.kind)
        {
            &mut self.images[i]
        } else {
            if self.images.len() >= 255 {
                return Err(fault(
                    "NVN native image declarations exhaust stage binding namespace",
                ));
            }
            spec.binding =
                stage.native_index() as u32 * n::IMAGE_BINDING_STRIDE + self.images.len() as u32;
            self.images.push(Group {
                declaration: spec,
                null,
                elements: Rows::narrow(),
                sampler_views: Default::default(),
                class,
            });
            self.images.last_mut().unwrap()
        };
        if group.declaration.instructions.last() != Some(&usage.instruction) {
            group.declaration.instructions.push(usage.instruction);
        }
        group.declaration.access |= usage.access;
        Ok(Some(group))
    }

    pub fn specialize(&self, spec: &mut n::Specialization) {
        spec.images = self.images.iter().map(|g| g.declaration.clone()).collect();
        spec.samplers = self
            .samplers
            .iter()
            .map(|(binding, rows)| n::SamplerBinding {
                binding: *binding,
                count: rows.entries.len() as u32,
                address_modes: rows.modes.clone(),
            })
            .collect();
    }

    pub fn directory_map(&self, runtime: bool) -> Result<(usize, DirectoryMap), BootFault> {
        let mut blocks = SmallVec::new();
        let mut headers = 0;
        let mut groups = SmallVec::new();
        if runtime {
            // Groups are assigned bindings in insertion order; the sampler
            // follows every image. Both the header and the entries use it.
            headers = self.images.len() + usize::from(self.samplers.is_some());
            let counts = self
                .images
                .iter()
                .map(|g| (g.declaration.binding, g.declaration.count))
                .chain(
                    self.samplers
                        .iter()
                        .map(|(binding, rows)| (*binding, rows.entries.len() as u32)),
                );
            counts
                .clone()
                .try_fold(headers as u32, |n, (_, count)| n.checked_add(count))
                .ok_or_else(|| fault("NVN image directory overflow"))?;
            groups.extend(counts);
        }
        for group in &self.images {
            blocks.push(group.elements.block(group.declaration.binding));
        }
        if let Some((binding, samplers)) = &self.samplers {
            blocks.push(samplers.block(*binding));
        }
        Ok((headers, DirectoryMap::new(blocks, groups)))
    }
}

fn sampled_fallback_class(usage: n::ImageUse) -> Option<ImageClass> {
    use n::ImageShape::*;
    let (shape, arrayed) = match usage.dimension_hint()? {
        0 => (D1, false),
        1 => (D2, false),
        2 => (D3, false),
        3 => (Cube, false),
        4 => (D1, true),
        5 => (D2, true),
        7 => (Cube, true),
        _ => return None,
    };
    if usage.comparison && shape == D3 {
        return None;
    }
    Some(ImageClass {
        shape,
        component: n::Scalar::Float,
        arrayed,
        multisampled: false,
        depth: usage.comparison,
        format: 0,
        texel_swizzle: [2, 3, 4, 5],
    })
}
