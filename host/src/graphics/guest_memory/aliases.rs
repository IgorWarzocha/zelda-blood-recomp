//! Flat per-pool alias and image-residency tracking for direct execution.
mod retirement;
use super::{
    pool::{Pool, ReadPools},
    *,
};
use nvn::abi as vk;
use nvn::direct::DirectRecorder;
use nvn::guest_layout::{self as layout, Layout, TexDesc};
use platform::fast_hash::{FastHashMap, FastHashSet};
use smallvec::SmallVec;
use std::{
    ops::Range,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(in crate::graphics) struct SceneImageKey {
    pub backing: u64,
    pub generation: u64,
    pub offset: u64,
    pub size: u64,
}

/// RAII token keeping a direct-heap-registered `Surface` tracked in `Registry`
/// so overlapping writes synchronize into it. Dropping removes it cleanly.
pub(in crate::graphics::guest_memory) struct DirectSurfaceRegistration {
    registry: Registry,
    surface_id: u64,
}

impl Drop for DirectSurfaceRegistration {
    fn drop(&mut self) {
        if let Ok(mut inner) = self.registry.inner.lock() {
            inner.unregister_direct_surface(self.surface_id);
            let more_direct =
                !inner.pending_direct_raw.is_empty() || !inner.pending_direct_images.is_empty();
            self.registry
                .has_pending_direct
                .store(more_direct, Ordering::Release);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct DirectMeta {
    pub vk_format: vk::Format,
    pub bytes_per_block: u32,
    pub samples: u32,
    pub compressed: bool,
    pub is_b10g11r11: bool,
    pub depth: bool,
    pub stencil: bool,
    pub depth_extent: u32,
    pub w: u32,
    pub h: u32,
    pub has_subresources: bool,
    pub layout_size: u64,
}

impl DirectMeta {
    pub(super) fn from_desc(
        desc: &TexDesc,
        layout: &Layout,
        _storage: u64,
    ) -> Result<Self, BootFault> {
        let info = layout::format_info(desc.format).map_err(fault)?;
        Ok(Self {
            vk_format: info.format,
            bytes_per_block: info.block.bytes,
            samples: desc.samples.max(1),
            compressed: info.block.width > 1 || info.block.height > 1,
            is_b10g11r11: info.format == vk::Format::B10G11R11_UFLOAT_PACK32,
            depth: info.depth,
            stencil: info.stencil,
            depth_extent: desc.depth,
            w: desc.width,
            h: desc.height,
            has_subresources: desc.level_count() > 1 || layout.layers > 1 || desc.depth > 1,
            layout_size: layout.size,
        })
    }
}

#[inline]
fn depth_color_compat(depth: vk::Format, color: vk::Format) -> bool {
    use vk::Format as F;
    match depth {
        F::D32_SFLOAT => matches!(color, F::R32_SFLOAT | F::R32_UINT | F::R32_SINT),
        F::D16_UNORM => matches!(
            color,
            F::R16_UNORM | F::R16_SNORM | F::R16_UINT | F::R16_SINT | F::R16_SFLOAT
        ),
        _ => false,
    }
}

#[derive(Clone)]
struct Backing {
    pool: Arc<Pool>,
    pool_serial: u64,
    offset: u64,
    size: u64,
}

impl Backing {
    fn range(&self) -> Range<u64> {
        self.offset..self.offset.saturating_add(self.size)
    }

    fn overlaps(&self, range: &Range<u64>) -> bool {
        let r = self.range();
        r.start < range.end && range.start < r.end
    }
}

fn region_overlaps_range(base: u64, region: &nvn::tiling::Region, target: &Range<u64>) -> bool {
    region.ranges().iter().any(|r| {
        let s = base.saturating_add(r.start);
        let e = base.saturating_add(r.end);
        s < target.end && target.start < e
    })
}

fn regions_overlap(
    a_base: u64,
    a: &nvn::tiling::Region,
    b_base: u64,
    b: &nvn::tiling::Region,
) -> bool {
    a.ranges().iter().any(|ra| {
        let as_ = a_base.saturating_add(ra.start);
        let ae = a_base.saturating_add(ra.end);
        b.ranges().iter().any(|rb| {
            let bs = b_base.saturating_add(rb.start);
            let be = b_base.saturating_add(rb.end);
            as_ < be && bs < ae
        })
    })
}

fn alias_qualifies(
    src_range: &Range<u64>,
    src_meta: &DirectMeta,
    dst_range: &Range<u64>,
    dst_meta: &DirectMeta,
) -> bool {
    if !(src_range.start < dst_range.end && dst_range.start < src_range.end) {
        return false;
    }
    if src_meta.compressed || dst_meta.compressed {
        return false;
    }
    if src_meta.bytes_per_block != dst_meta.bytes_per_block || src_meta.samples != dst_meta.samples
    {
        return false;
    }
    if src_meta.is_b10g11r11 && dst_meta.is_b10g11r11 {
        return if src_range.start == dst_range.start {
            src_meta.w == dst_meta.w
                && src_meta.h == dst_meta.h
                && src_meta.depth_extent == dst_meta.depth_extent
                && (src_meta.layout_size == dst_meta.layout_size
                    || src_meta.has_subresources
                    || dst_meta.has_subresources)
        } else {
            let sub_in = |inner_r: &Range<u64>,
                          inner_m: &DirectMeta,
                          outer_r: &Range<u64>,
                          outer_m: &DirectMeta| {
                outer_m.has_subresources
                    && inner_r.start > outer_r.start
                    && inner_r.end <= outer_r.end
                    && inner_m.w <= outer_m.w
                    && inner_m.h <= outer_m.h
            };
            sub_in(src_range, src_meta, dst_range, dst_meta)
                || sub_in(dst_range, dst_meta, src_range, src_meta)
        };
    }
    if src_meta.is_b10g11r11 || dst_meta.is_b10g11r11 {
        return false;
    }
    if (
        src_range.start,
        src_meta.w,
        src_meta.h,
        src_meta.depth_extent,
        src_meta.layout_size,
    ) != (
        dst_range.start,
        dst_meta.w,
        dst_meta.h,
        dst_meta.depth_extent,
        dst_meta.layout_size,
    ) {
        return false;
    }
    if src_meta.depth || src_meta.stencil || dst_meta.depth || dst_meta.stencil {
        return src_meta.vk_format == dst_meta.vk_format
            || depth_color_compat(src_meta.vk_format, dst_meta.vk_format)
            || depth_color_compat(dst_meta.vk_format, src_meta.vk_format);
    }
    true
}

#[derive(Clone, Copy)]
struct LinearR8 {
    row_bytes: u64,
    image_bytes: u64,
    width: u32,
    height: u32,
    cpu_addr: Option<u64>,
    last_hash: u64,
}

struct ImageEntry {
    surface: nvn::Surface,
    desc: TexDesc,
    layout: Layout,
    meta: DirectMeta,
    storage: u64,
    pool: Arc<Pool>,
    backing: Option<Backing>,
    linear_r8: Option<LinearR8>,
    linear_dirty: bool,
    raw_dirty: bool,
    tiling_regions: Option<SmallVec<[Arc<nvn::tiling::Region>; 1]>>,
    written_gen: u64,
    remapped: bool,
    synced_gen: u64,
    cpu_raw_synced_gen: u64,
    image_to_raw_synced_gen: u64,
    pending_from: Option<(u64, u64)>,
    downstream_aliases: SmallVec<[u64; 4]>,
    direct_count: u32,
    direct_regions: SmallVec<[nvn::TextureRegion; 2]>,
    scene_key: Option<(u64, Option<SceneImageKey>)>,
}

impl ImageEntry {
    fn is_dirty(&self) -> bool {
        self.pending_from.is_some() || self.raw_dirty || self.linear_dirty
    }

    fn tiling_regions(&mut self) -> Option<SmallVec<[Arc<nvn::tiling::Region>; 1]>> {
        if let Some(existing) = &self.tiling_regions {
            return Some(existing.clone());
        }
        let info = layout::format_info(self.desc.format).ok()?;
        let stride = if self.desc.is_linear() {
            layout::linear_stride(&self.desc).ok()?
        } else {
            0
        };
        let aspect = full_aspect(info);
        let mut regions: SmallVec<[Arc<nvn::tiling::Region>; 1]> = SmallVec::new();
        for level in 0..self.desc.level_count() {
            for layer in 0..self.layout.layers {
                let w = (self.desc.width >> level).max(1);
                let h = if matches!(self.desc.target, 0 | 3) {
                    1
                } else {
                    (self.desc.height >> level).max(1)
                };
                let d = if self.desc.target == 2 {
                    (self.desc.depth >> level).max(1)
                } else {
                    1
                };
                let geom = self.layout.level_geometry(&self.desc, level, layer).ok()?;
                let region = nvn::TextureRegion {
                    level,
                    layer,
                    offset: [0; 3],
                    extent: [w, h, d],
                    aspects: aspect,
                };
                regions.push(Arc::new(
                    nvn::tiling::Region::new(info, geom, stride, region).ok()?,
                ));
            }
        }
        if regions.is_empty() {
            return None;
        }
        self.tiling_regions = Some(regions.clone());
        Some(regions)
    }
}

fn full_aspect(info: layout::FormatInfo) -> vk::ImageAspectFlags {
    let mut flags = vk::ImageAspectFlags::empty();
    if info.depth {
        flags |= vk::ImageAspectFlags::DEPTH;
    }
    if info.stencil {
        flags |= vk::ImageAspectFlags::STENCIL;
    }
    if flags.is_empty() {
        vk::ImageAspectFlags::COLOR
    } else {
        flags
    }
}

fn resolve_backing(
    pools: Option<&ReadPools>,
    pool: &Arc<Pool>,
    storage: u64,
    size: u64,
) -> Option<Backing> {
    if !pool.is_live() {
        return None;
    }
    if !pool.is_virtual() {
        return Some(Backing {
            pool: pool.clone(),
            pool_serial: pool.serial,
            offset: storage.saturating_sub(pool.address),
            size,
        });
    }
    let span = pools?.contiguous_storage(pool, storage, size)?;
    if !span.pool.is_live() {
        return None;
    }
    Some(Backing {
        pool: span.pool.clone(),
        pool_serial: span.pool.serial,
        offset: span.offset,
        size: span.bytes,
    })
}

struct Inner {
    gen_counter: u64,
    image_pools_gen: u64,
    recent_writers: SmallVec<[u64; 8]>,
    pools: Option<ReadPools>,
    owners: FastHashMap<u64, ImageEntry>,
    by_backing_pool: FastHashMap<u64, Vec<u64>>,
    virtual_ids: Vec<u64>,
    dirty_virtual_backings: FastHashSet<u64>,
    linear_r8_ids: Vec<u64>,
    dirty_targets: FastHashSet<u64>,
    dirty_linear: FastHashSet<u64>,
    dirty_raw: FastHashMap<u64, Vec<(Range<u64>, u64)>>,
    unflushed_to_raw: FastHashMap<u64, SmallVec<[u64; 8]>>,
    pending_direct_images: FastHashSet<(u64, u64)>,
    pending_direct_raw: FastHashSet<u64>,
    new_virtual_bytes: u64,
}

impl Default for Inner {
    fn default() -> Self {
        Self {
            gen_counter: 0,
            image_pools_gen: 1,
            recent_writers: SmallVec::new(),
            pools: None,
            owners: FastHashMap::default(),
            by_backing_pool: FastHashMap::default(),
            virtual_ids: Vec::new(),
            dirty_virtual_backings: FastHashSet::default(),
            linear_r8_ids: Vec::new(),
            dirty_targets: FastHashSet::default(),
            dirty_linear: FastHashSet::default(),
            dirty_raw: FastHashMap::default(),
            unflushed_to_raw: FastHashMap::default(),
            pending_direct_images: FastHashSet::default(),
            pending_direct_raw: FastHashSet::default(),
            new_virtual_bytes: 0,
        }
    }
}

impl Inner {
    fn next_gen(&mut self) -> u64 {
        self.gen_counter = self.gen_counter.wrapping_add(1).max(1);
        self.gen_counter
    }

    fn bump_image_pools_gen(&mut self) {
        self.image_pools_gen = self.image_pools_gen.wrapping_add(1).max(1);
    }

    fn add_to_backing_pool(&mut self, serial: u64, id: u64) {
        let is_new_pool = !self.by_backing_pool.contains_key(&serial);
        let list = self.by_backing_pool.entry(serial).or_default();
        if !list.contains(&id) {
            list.push(id);
        }
        if is_new_pool {
            self.bump_image_pools_gen();
        }
    }

    fn remove_from_backing_pool(&mut self, serial: u64, id: u64) {
        if let Some(list) = self.by_backing_pool.get_mut(&serial) {
            list.retain(|&x| x != id);
            if list.is_empty() {
                self.by_backing_pool.remove(&serial);
                self.bump_image_pools_gen();
            }
        }
    }

    fn insert_unflushed(&mut self, backing_serial: u64, id: u64) {
        let list = self.unflushed_to_raw.entry(backing_serial).or_default();
        if !list.contains(&id) {
            list.push(id);
        }
    }

    fn remove_unflushed(&mut self, backing_serial: u64, id: u64) {
        if let Some(list) = self.unflushed_to_raw.get_mut(&backing_serial) {
            list.retain(|x| *x != id);
            if list.is_empty() {
                self.unflushed_to_raw.remove(&backing_serial);
            }
        }
    }

    fn unregister_direct_surface(&mut self, id: u64) {
        if let Some(entry) = self.owners.get_mut(&id) {
            entry.direct_count = entry.direct_count.saturating_sub(1);
            if entry.direct_count == 0 {
                entry.direct_regions.clear();
            }
        }
        self.pending_direct_images.retain(|&(_, dst)| dst != id);
        self.pending_direct_raw.remove(&id);
    }

    fn unlink_aliases_for(&mut self, id: u64, backing_serial: u64) {
        if let Some(e) = self.owners.get_mut(&id) {
            e.downstream_aliases.clear();
        }
        if let Some(ids) = self.by_backing_pool.get(&backing_serial).cloned() {
            for other_id in ids {
                if other_id != id
                    && let Some(other) = self.owners.get_mut(&other_id)
                {
                    other.downstream_aliases.retain(|x| *x != id);
                }
            }
        }
    }

    fn link_aliases_for(&mut self, id: u64, backing_serial: u64) {
        let Some((src_range, src_meta)) = self
            .owners
            .get(&id)
            .and_then(|e| Some((e.backing.as_ref()?.range(), e.meta)))
        else {
            return;
        };
        let mut to_dst: SmallVec<[u64; 4]> = SmallVec::new();
        let mut from_src: SmallVec<[u64; 4]> = SmallVec::new();
        if let Some(ids) = self.by_backing_pool.get(&backing_serial) {
            for &other_id in ids {
                if other_id == id {
                    continue;
                }
                let Some(other) = self.owners.get(&other_id) else {
                    continue;
                };
                let Some(other_b) = &other.backing else {
                    continue;
                };
                let dst_range = other_b.range();
                if alias_qualifies(&src_range, &src_meta, &dst_range, &other.meta) {
                    to_dst.push(other_id);
                }
                if alias_qualifies(&dst_range, &other.meta, &src_range, &src_meta) {
                    from_src.push(other_id);
                }
            }
        }
        if let Some(entry) = self.owners.get_mut(&id) {
            for dst in to_dst {
                if !entry.downstream_aliases.contains(&dst) {
                    entry.downstream_aliases.push(dst);
                }
            }
        }
        for src_id in from_src {
            if let Some(other) = self.owners.get_mut(&src_id)
                && !other.downstream_aliases.contains(&id)
            {
                other.downstream_aliases.push(id);
            }
        }
    }

    fn note_recent_writer(&mut self, id: u64) {
        if !self.recent_writers.contains(&id) {
            if self.recent_writers.len() == 8 {
                self.recent_writers.remove(0);
            }
            self.recent_writers.push(id);
        }
    }

    fn remove_image(&mut self, id: u64) {
        let Some(entry) = self.owners.remove(&id) else {
            return;
        };
        if let Some(backing) = &entry.backing {
            self.unlink_aliases_for(id, backing.pool_serial);
            self.remove_from_backing_pool(backing.pool_serial, id);
            self.remove_unflushed(backing.pool_serial, id);
        }
        self.virtual_ids.retain(|&x| x != id);
        self.dirty_virtual_backings.remove(&id);
        self.linear_r8_ids.retain(|&x| x != id);
        self.dirty_targets.remove(&id);
        self.dirty_linear.remove(&id);
        self.pending_direct_images
            .retain(|&(src, dst)| src != id && dst != id);
        self.pending_direct_raw.remove(&id);
        self.recent_writers.retain(|x| *x != id);
    }
}

#[derive(Clone)]
pub(in crate::graphics) struct Registry {
    inner: Arc<Mutex<Inner>>,
    has_any_dirty: Arc<AtomicBool>,
    has_pending_direct: Arc<AtomicBool>,
    has_linear_r8: Arc<AtomicBool>,
    image_pools_gen: Arc<AtomicU64>,
}

impl Default for Registry {
    fn default() -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner::default())),
            has_any_dirty: Arc::new(AtomicBool::new(false)),
            has_pending_direct: Arc::new(AtomicBool::new(false)),
            has_linear_r8: Arc::new(AtomicBool::new(false)),
            image_pools_gen: Arc::new(AtomicU64::new(1)),
        }
    }
}

impl Registry {
    pub(super) fn new(pools: ReadPools) -> Self {
        let inner = Inner {
            pools: Some(pools),
            ..Inner::default()
        };
        Self {
            inner: Arc::new(Mutex::new(inner)),
            has_any_dirty: Arc::new(AtomicBool::new(false)),
            has_pending_direct: Arc::new(AtomicBool::new(false)),
            has_linear_r8: Arc::new(AtomicBool::new(false)),
            image_pools_gen: Arc::new(AtomicU64::new(1)),
        }
    }

    pub(in crate::graphics) fn image_pools_gen(&self) -> u64 {
        self.image_pools_gen.load(Ordering::Acquire)
    }

    pub(in crate::graphics) fn pool_has_images(&self, pool_serial: u64) -> bool {
        self.inner
            .lock()
            .is_ok_and(|inner| inner.by_backing_pool.contains_key(&pool_serial))
    }

    pub(in crate::graphics) fn has_pending_direct(&self) -> bool {
        self.has_pending_direct.load(Ordering::Acquire)
    }

    fn refresh_atomics(&self, inner: &Inner) {
        self.has_any_dirty
            .store(!inner.dirty_targets.is_empty(), Ordering::Release);
        let more_direct =
            !inner.pending_direct_raw.is_empty() || !inner.pending_direct_images.is_empty();
        self.has_pending_direct
            .store(more_direct, Ordering::Release);
        self.image_pools_gen
            .store(inner.image_pools_gen, Ordering::Release);
    }

    pub(in crate::graphics::guest_memory) fn update_pools(
        &self,
        pools: ReadPools,
    ) -> Result<(), BootFault> {
        let mut inner = self.inner.lock().map_err(fault)?;
        inner.pools = Some(pools);
        let dirty: SmallVec<[u64; 8]> = inner.dirty_virtual_backings.drain().collect();
        if dirty.is_empty() {
            return Ok(());
        }
        inner.recent_writers.clear();
        let pools_ref = inner.pools.clone();
        for id in dirty {
            let (old_serial, new_backing) = {
                let Some(entry) = inner.owners.get_mut(&id) else {
                    continue;
                };
                let old_serial = entry.backing.as_ref().map(|b| b.pool_serial);
                let new_backing = resolve_backing(
                    pools_ref.as_ref(),
                    &entry.pool,
                    entry.storage,
                    entry.layout.size,
                );
                entry.backing = new_backing.clone();
                entry.scene_key = None;
                (old_serial, new_backing)
            };
            if let Some(old_s) = old_serial {
                inner.unlink_aliases_for(id, old_s);
                if new_backing.as_ref().map(|b| b.pool_serial) != Some(old_s) {
                    inner.remove_from_backing_pool(old_s, id);
                    inner.remove_unflushed(old_s, id);
                }
            }
            if let Some(b) = new_backing {
                let serial = b.pool_serial;
                inner.add_to_backing_pool(serial, id);
                inner.link_aliases_for(id, serial);
                let range = b.range();
                let meta = inner.owners[&id].meta;
                let written_gen = inner.owners[&id].written_gen;
                let synced_gen = inner.owners[&id].synced_gen;
                if written_gen > inner.owners[&id].image_to_raw_synced_gen {
                    inner.insert_unflushed(serial, id);
                }
                let mut best_writer: Option<(u64, u64)> = None;
                if let Some(ids) = inner.by_backing_pool.get(&serial) {
                    for &other_id in ids {
                        if other_id == id {
                            continue;
                        }
                        let Some(other) = inner.owners.get(&other_id) else {
                            continue;
                        };
                        let Some(other_b) = &other.backing else {
                            continue;
                        };
                        if other.written_gen > written_gen
                            && other.written_gen > synced_gen
                            && alias_qualifies(&other_b.range(), &other.meta, &range, &meta)
                            && best_writer.is_none_or(|(_, g)| other.written_gen > g)
                        {
                            best_writer = Some((other_id, other.written_gen));
                        }
                    }
                }
                if let Some((src_id, src_gen)) = best_writer {
                    if let Some(entry) = inner.owners.get_mut(&id) {
                        entry.pending_from = Some((src_id, src_gen));
                        if entry.direct_count > 0 {
                            inner.pending_direct_images.insert((src_id, id));
                        }
                    }
                    inner.dirty_targets.insert(id);
                }
            }
        }
        self.refresh_atomics(&inner);
        Ok(())
    }

    pub(super) fn install(
        &self,
        surface: &nvn::Surface,
        desc: TexDesc,
        layout: Layout,
        storage: u64,
        pool: Arc<Pool>,
    ) -> Result<(), BootFault> {
        let id = surface.identity();
        let meta = DirectMeta::from_desc(&desc, &layout, storage)?;
        let is_virtual = pool.is_virtual();
        let offset = if is_virtual {
            0
        } else {
            storage.saturating_sub(pool.address)
        };
        let linear_r8 = if desc.is_linear()
            && desc.format == 1
            && desc.target == 1
            && desc.level_count() == 1
            && desc.samples <= 1
            && !is_virtual
        {
            let stride = u64::from(layout::linear_stride(&desc).map_err(fault)?);
            Some(LinearR8 {
                row_bytes: stride,
                image_bytes: layout.size,
                width: desc.width,
                height: desc.height,
                cpu_addr: pool.cpu().and_then(|c| c.checked_add(offset)),
                last_hash: 0,
            })
        } else {
            None
        };
        let mut inner = self.inner.lock().map_err(fault)?;
        if inner.owners.contains_key(&id) {
            return Ok(());
        }
        let backing = resolve_backing(inner.pools.as_ref(), &pool, storage, layout.size);
        let entry = ImageEntry {
            surface: surface.clone(),
            desc,
            layout,
            meta,
            storage,
            pool,
            backing: backing.clone(),
            linear_r8,
            linear_dirty: false,
            raw_dirty: false,
            tiling_regions: None,
            written_gen: 0,
            remapped: false,
            synced_gen: 0,
            cpu_raw_synced_gen: 0,
            image_to_raw_synced_gen: 0,
            pending_from: None,
            downstream_aliases: SmallVec::new(),
            direct_count: 0,
            direct_regions: SmallVec::new(),
            scene_key: None,
        };
        let is_linear_r8 = entry.linear_r8.is_some();
        if is_virtual {
            inner.virtual_ids.push(id);
            inner.new_virtual_bytes = inner
                .new_virtual_bytes
                .saturating_add(surface.allocation_bytes());
        }
        if is_linear_r8 {
            inner.linear_r8_ids.push(id);
            self.has_linear_r8.store(true, Ordering::Release);
        }
        inner.owners.insert(id, entry);
        inner.recent_writers.clear();
        if let Some(b) = backing {
            let serial = b.pool_serial;
            let dst_range = b.range();
            inner.add_to_backing_pool(serial, id);
            inner.link_aliases_for(id, serial);
            let mut best_writer: Option<(u64, u64)> = None;
            for &other_id in inner.by_backing_pool[&serial].iter() {
                if other_id == id {
                    continue;
                }
                let Some(other) = inner.owners.get(&other_id) else {
                    continue;
                };
                let Some(other_b) = &other.backing else {
                    continue;
                };
                if other.written_gen > 0
                    && other.pool.is_live()
                    && alias_qualifies(&other_b.range(), &other.meta, &dst_range, &meta)
                    && best_writer.is_none_or(|(_, g)| other.written_gen > g)
                {
                    best_writer = Some((other_id, other.written_gen));
                }
            }
            if let Some((src_id, src_gen)) = best_writer {
                if let Some(e) = inner.owners.get_mut(&id) {
                    e.pending_from = Some((src_id, src_gen));
                }
                inner.dirty_targets.insert(id);
            }
            if let Some(raw_gen) = inner.dirty_raw.get(&serial).and_then(|list| {
                list.iter()
                    .filter(|(r, _)| r.start < dst_range.end && dst_range.start < r.end)
                    .map(|(_, g)| *g)
                    .max()
            }) && let Some(e) = inner.owners.get_mut(&id)
                && e.cpu_raw_synced_gen < raw_gen
                && e.written_gen < raw_gen
            {
                e.raw_dirty = true;
                inner.dirty_targets.insert(id);
            }
        }
        self.refresh_atomics(&inner);
        Ok(())
    }

    pub(in crate::graphics::guest_memory) fn register_direct_surface(
        &self,
        surface: &nvn::Surface,
        regions: &[nvn::TextureRegion],
    ) -> Result<DirectSurfaceRegistration, BootFault> {
        let id = surface.identity();
        let mut inner = self.inner.lock().map_err(fault)?;
        inner.recent_writers.clear();
        let (linear_dirty, raw_dirty, pending_from) = {
            let Some(entry) = inner.owners.get_mut(&id) else {
                return Ok(DirectSurfaceRegistration {
                    registry: self.clone(),
                    surface_id: id,
                });
            };
            entry.direct_count += 1;
            for r in regions {
                if !entry.direct_regions.contains(r) {
                    entry.direct_regions.push(*r);
                }
            }
            (entry.linear_dirty, entry.raw_dirty, entry.pending_from)
        };
        if linear_dirty || raw_dirty {
            if linear_dirty {
                inner.dirty_linear.insert(id);
            }
            inner.pending_direct_raw.insert(id);
        }
        if let Some((src_id, _)) = pending_from {
            inner.pending_direct_images.insert((src_id, id));
        }
        self.refresh_atomics(&inner);
        Ok(DirectSurfaceRegistration {
            registry: self.clone(),
            surface_id: id,
        })
    }

    /// Marks overlapping linear-R8 or non-linear registered images as dirty
    /// after a CPU `FlushMappedRange` or raw GPU buffer write on `(pool_serial, range)`.
    pub(super) fn mark_cpu_flush(&self, pool_serial: u64, range: Range<u64>) {
        if range.is_empty() {
            return;
        }
        let Ok(mut inner) = self.inner.lock() else {
            return;
        };
        let Some(ids) = inner.by_backing_pool.get(&pool_serial).cloned() else {
            return;
        };
        inner.recent_writers.clear();
        let gen_id = inner.next_gen();
        let mut any_tiled = false;
        for id in ids {
            let (overlaps, is_linear, direct) = {
                let Some(entry) = inner.owners.get_mut(&id) else {
                    continue;
                };
                let Some(b) = &entry.backing else {
                    continue;
                };
                if !b.overlaps(&range) {
                    continue;
                }
                if entry.linear_r8.is_some() {
                    entry.linear_dirty = true;
                    (true, true, entry.direct_count > 0)
                } else {
                    entry.raw_dirty = true;
                    (true, false, entry.direct_count > 0)
                }
            };
            if !overlaps {
                continue;
            }
            inner.dirty_targets.insert(id);
            if is_linear {
                inner.dirty_linear.insert(id);
            } else {
                any_tiled = true;
            }
            if direct {
                inner.pending_direct_raw.insert(id);
            }
        }
        if any_tiled {
            let list = inner.dirty_raw.entry(pool_serial).or_default();
            if let Some(existing) = list.iter_mut().find(|(r, _)| *r == range) {
                existing.1 = gen_id;
            } else {
                list.push((range, gen_id));
                if list.len() > 64 {
                    let drop_n = list.len() - 64;
                    list.drain(..drop_n);
                }
            }
        }
        self.refresh_atomics(&inner);
    }

    pub(in crate::graphics) fn mark_raw_write(&self, pool_serial: u64, range: Range<u64>) {
        self.mark_cpu_flush(pool_serial, range);
    }

    pub(in crate::graphics) fn has_dirty_images_in_range(
        &self,
        pool_serial: u64,
        range: Range<u64>,
    ) -> bool {
        let Ok(inner) = self.inner.lock() else {
            return false;
        };
        let Some(ids) = inner.unflushed_to_raw.get(&pool_serial) else {
            return false;
        };
        ids.iter().any(|id| {
            inner.owners.get(id).is_some_and(|entry| {
                entry.written_gen > entry.image_to_raw_synced_gen
                    && entry
                        .backing
                        .as_ref()
                        .is_some_and(|b| b.pool_serial == pool_serial && b.overlaps(&range))
            })
        })
    }

    pub(in crate::graphics) fn note_image_write(&self, surface: &nvn::Surface) {
        let id = surface.identity();
        let Ok(mut inner) = self.inner.lock() else {
            return;
        };
        if inner.recent_writers.contains(&id) {
            return;
        }
        let gen_id = inner.next_gen();
        let Some((backing_serial, aliases)) = inner.owners.get_mut(&id).map(|entry| {
            entry.written_gen = gen_id;
            entry.synced_gen = gen_id;
            entry.cpu_raw_synced_gen = gen_id;
            entry.linear_dirty = false;
            entry.raw_dirty = false;
            entry.pending_from = None;
            (
                entry.backing.as_ref().map(|b| b.pool_serial),
                entry.downstream_aliases.clone(),
            )
        }) else {
            return;
        };
        inner.note_recent_writer(id);
        inner.dirty_targets.remove(&id);
        inner.dirty_linear.remove(&id);
        inner.pending_direct_raw.remove(&id);
        inner.pending_direct_images.retain(|&(_, dst)| dst != id);

        let Some(serial) = backing_serial else {
            self.refresh_atomics(&inner);
            return;
        };
        inner.insert_unflushed(serial, id);

        for other_id in aliases {
            let is_direct = if let Some(other) = inner.owners.get_mut(&other_id) {
                other.pending_from = Some((id, gen_id));
                other.direct_count > 0
            } else {
                continue;
            };
            inner.dirty_targets.insert(other_id);
            if is_direct {
                inner.pending_direct_images.insert((id, other_id));
            }
        }
        self.refresh_atomics(&inner);
    }

    pub(in crate::graphics) fn has_linear_r8(&self) -> bool {
        self.has_linear_r8.load(Ordering::Acquire)
    }

    pub(in crate::graphics) fn collect_changed_linear_r8(
        &self,
        space: &crate::map::SharedSpace,
    ) -> Result<SmallVec<[(nvn::Surface, nvn::TextureRegion, Vec<u8>); 2]>, BootFault> {
        let mut out = SmallVec::new();
        if !self.has_linear_r8.load(Ordering::Acquire) {
            return Ok(out);
        }
        let candidates: SmallVec<[(u64, nvn::Surface, LinearR8); 4]> = {
            let inner = self.inner.lock().map_err(fault)?;
            inner
                .linear_r8_ids
                .iter()
                .filter_map(|&id| {
                    let entry = inner.owners.get(&id)?;
                    let lr8 = entry.linear_r8?;
                    (entry.pool.is_live() && entry.direct_count > 0 && lr8.cpu_addr.is_some())
                        .then(|| (id, entry.surface.clone(), lr8))
                })
                .collect()
        };
        if candidates.is_empty() {
            return Ok(out);
        }
        let mut scratch = Vec::new();
        for (id, surface, lr8) in candidates {
            let cpu_addr = lr8.cpu_addr.unwrap();
            let Ok(len) = usize::try_from(lr8.image_bytes) else {
                continue;
            };
            scratch.resize(len, 0);
            let read_ok = {
                let mem = space
                    .lock()
                    .map_err(|_| BootFault::Poisoned { what: "memory" })?;
                let va = memory::GuestAddr::new(cpu_addr);
                mem.readable(va, lr8.image_bytes) && mem.read(va, &mut scratch).is_ok()
            };
            if !read_ok {
                continue;
            }
            let hash = hash_linear_bytes(&scratch);
            let changed = {
                let mut inner = self.inner.lock().map_err(fault)?;
                let changed_and_clean = if let Some(entry) = inner.owners.get_mut(&id)
                    && let Some(cur) = &mut entry.linear_r8
                    && cur.last_hash != hash
                {
                    cur.last_hash = hash;
                    entry.linear_dirty = false;
                    Some(!entry.is_dirty())
                } else {
                    None
                };
                if let Some(clean) = changed_and_clean {
                    inner.dirty_linear.remove(&id);
                    inner.pending_direct_raw.remove(&id);
                    if clean {
                        inner.dirty_targets.remove(&id);
                    }
                    self.refresh_atomics(&inner);
                    true
                } else {
                    false
                }
            };
            if !changed {
                continue;
            }
            let width = usize::from(u16::try_from(lr8.width).unwrap_or(u16::MAX));
            let row = usize::try_from(lr8.row_bytes).unwrap_or(width);
            let height = usize::try_from(lr8.height).unwrap_or(1);
            let bytes = if row == width && width.saturating_mul(height) == scratch.len() {
                scratch.clone()
            } else {
                let mut packed = Vec::with_capacity(width.saturating_mul(height));
                for y in 0..height {
                    let start = y * row;
                    let end = (start + width).min(scratch.len());
                    if start < end {
                        packed.extend_from_slice(&scratch[start..end]);
                    }
                }
                packed
            };
            let region = nvn::TextureRegion {
                level: 0,
                layer: 0,
                offset: [0; 3],
                extent: [lr8.width, lr8.height, 1],
                aspects: vk::ImageAspectFlags::COLOR,
            };
            out.push((surface, region, bytes));
        }
        Ok(out)
    }

    /// Synchronize any pending direct-heap sampled aliases or linear-R8 uploads
    /// before a graphics draw or compute dispatch, deferring aliases sourced from
    /// currently bound active render targets.
    pub(in crate::graphics) fn flush_direct_uses(
        &self,
        rec: &mut DirectRecorder<'_>,
        active_targets: &[u64],
    ) -> Result<(), BootFault> {
        if !self.has_pending_direct.load(Ordering::Acquire) {
            return Ok(());
        }
        let mut inner = self.inner.lock().map_err(fault)?;
        let linear_ids: SmallVec<[u64; 8]> = inner.pending_direct_raw.drain().collect();
        for id in linear_ids {
            Self::sync_from_raw_locked(&mut inner, rec, id)?;
        }
        let mut pairs: SmallVec<[(u64, u64); 8]> = SmallVec::new();
        inner.pending_direct_images.retain(|&(src_id, dst_id)| {
            if active_targets.contains(&src_id) {
                true
            } else {
                pairs.push((src_id, dst_id));
                false
            }
        });
        for (src_id, dst_id) in pairs {
            Self::sync_pair_locked(&mut inner, rec, src_id, dst_id)?;
        }
        self.refresh_atomics(&inner);
        Ok(())
    }

    /// Synchronize any overlapping aliases or CPU linear-R8 flushes into `surface`
    /// before it is bound/read by the GPU.
    pub(in crate::graphics) fn prepare_image_use(
        &self,
        rec: &mut DirectRecorder<'_>,
        surface: &nvn::Surface,
        full_overwrite: bool,
    ) -> Result<(), BootFault> {
        if !full_overwrite && !self.has_any_dirty.load(Ordering::Acquire) {
            return Ok(());
        }
        let id = surface.identity();
        let mut inner = self.inner.lock().map_err(fault)?;
        inner.recent_writers.clear();
        if full_overwrite {
            if inner.new_virtual_bytes >= 512 * 1024 * 1024 {
                inner.retire_overwritten(rec);
            }
            let gen_id = inner.next_gen();
            let backing_serial = if let Some(entry) = inner.owners.get_mut(&id) {
                entry.written_gen = gen_id;
                entry.synced_gen = gen_id;
                entry.cpu_raw_synced_gen = gen_id;
                entry.linear_dirty = false;
                entry.raw_dirty = false;
                entry.pending_from = None;
                entry.backing.as_ref().map(|b| b.pool_serial)
            } else {
                None
            };
            inner.recent_writers.clear();
            inner.dirty_targets.remove(&id);
            inner.dirty_linear.remove(&id);
            inner.pending_direct_raw.remove(&id);
            inner.pending_direct_images.retain(|&(_, dst)| dst != id);
            if let Some(serial) = backing_serial {
                inner.insert_unflushed(serial, id);
            }
            self.refresh_atomics(&inner);
            return Ok(());
        }
        if !inner.dirty_targets.contains(&id) {
            return Ok(());
        }
        let (needs_raw, pending_src) = {
            let Some(entry) = inner.owners.get_mut(&id) else {
                inner.dirty_targets.remove(&id);
                self.refresh_atomics(&inner);
                return Ok(());
            };
            let needs_raw = entry.linear_dirty || entry.raw_dirty;
            let pending_src = entry.pending_from.take().map(|(src, _)| src);
            (needs_raw, pending_src)
        };
        if needs_raw {
            Self::sync_from_raw_locked(&mut inner, rec, id)?;
            inner.pending_direct_raw.remove(&id);
        }
        if let Some(src_id) = pending_src {
            Self::sync_pair_locked(&mut inner, rec, src_id, id)?;
            inner.pending_direct_images.remove(&(src_id, id));
        }
        inner.dirty_targets.remove(&id);
        self.refresh_atomics(&inner);
        Ok(())
    }

    /// Synchronize any dirty GPU-written image overlapping `(pool_serial, range)`
    /// back into the raw pool buffer.
    pub(in crate::graphics) fn sync_pool_range_to_raw(
        &self,
        rec: &mut DirectRecorder<'_>,
        pool_serial: u64,
        range: Range<u64>,
    ) -> Result<bool, BootFault> {
        let mut inner = self.inner.lock().map_err(fault)?;
        let Some(candidates) = inner.unflushed_to_raw.get(&pool_serial) else {
            return Ok(false);
        };
        let dirty_srcs: SmallVec<[u64; 4]> = candidates
            .iter()
            .copied()
            .filter(|id| {
                inner.owners.get(id).is_some_and(|entry| {
                    entry.written_gen > entry.image_to_raw_synced_gen
                        && entry
                            .backing
                            .as_ref()
                            .is_some_and(|b| b.pool_serial == pool_serial && b.overlaps(&range))
                })
            })
            .collect();
        let mut synced = false;
        for id in dirty_srcs {
            if Self::sync_image_to_raw_locked(&mut inner, rec, id)? {
                synced = true;
            }
        }
        if synced {
            inner.recent_writers.clear();
        }
        Ok(synced)
    }

    fn sync_from_raw_locked(
        inner: &mut Inner,
        rec: &mut DirectRecorder<'_>,
        id: u64,
    ) -> Result<(), BootFault> {
        let (linear_r8, linear_dirty, raw_dirty, backing, surface) = {
            let Some(entry) = inner.owners.get(&id) else {
                return Ok(());
            };
            let Some(b) = &entry.backing else {
                return Ok(());
            };
            if !b.pool.is_live() {
                return Ok(());
            }
            (
                entry.linear_r8,
                entry.linear_dirty,
                entry.raw_dirty,
                b.clone(),
                entry.surface.clone(),
            )
        };
        inner.dirty_linear.remove(&id);
        if linear_dirty && let Some(lr8) = linear_r8 {
            if let Ok(slice) = backing.pool.physical(backing.offset, backing.size) {
                let region = nvn::TextureRegion {
                    level: 0,
                    layer: 0,
                    offset: [0; 3],
                    extent: [lr8.width, lr8.height, 1],
                    aspects: vk::ImageAspectFlags::COLOR,
                };
                rec.copy_buffer_to_texture(
                    &slice,
                    &surface,
                    region,
                    lr8.row_bytes,
                    lr8.image_bytes,
                )
                .map_err(fault)?;
                inner.recent_writers.clear();
            }
            if let Some(entry) = inner.owners.get_mut(&id) {
                entry.linear_dirty = false;
                entry.raw_dirty = false;
                if !entry.is_dirty() {
                    inner.dirty_targets.remove(&id);
                }
            }
            return Ok(());
        }
        if !raw_dirty {
            return Ok(());
        }
        let max_raw_gen = inner
            .dirty_raw
            .get(&backing.pool_serial)
            .map(|list| {
                let range = backing.range();
                list.iter()
                    .filter(|(r, _)| r.start < range.end && range.start < r.end)
                    .map(|(_, g)| *g)
                    .max()
                    .unwrap_or(0)
            })
            .unwrap_or(0);
        if max_raw_gen == 0 {
            if let Some(entry) = inner.owners.get_mut(&id) {
                entry.raw_dirty = false;
                if !entry.is_dirty() {
                    inner.dirty_targets.remove(&id);
                }
            }
            return Ok(());
        }
        let (written_gen, cpu_raw_synced_gen) = inner
            .owners
            .get(&id)
            .map_or((0, 0), |e| (e.written_gen, e.cpu_raw_synced_gen));
        if written_gen >= max_raw_gen || cpu_raw_synced_gen >= max_raw_gen {
            if let Some(entry) = inner.owners.get_mut(&id) {
                entry.raw_dirty = false;
                if !entry.is_dirty() {
                    inner.dirty_targets.remove(&id);
                }
            }
            return Ok(());
        }
        let Ok(slice) = backing.pool.physical(backing.offset, backing.size) else {
            return Ok(());
        };
        let dirty_ranges: SmallVec<[Range<u64>; 4]> = inner
            .dirty_raw
            .get(&backing.pool_serial)
            .map(|list| {
                let range = backing.range();
                list.iter()
                    .filter(|(r, g)| {
                        *g > written_gen
                            && *g > cpu_raw_synced_gen
                            && r.start < range.end
                            && range.start < r.end
                    })
                    .map(|(r, _)| r.clone())
                    .collect()
            })
            .unwrap_or_default();
        let regions_opt = inner.owners.get_mut(&id).and_then(|e| e.tiling_regions());
        if let Some(regions) = regions_opt {
            for tregion in &regions {
                if !dirty_ranges
                    .iter()
                    .any(|r| region_overlaps_range(backing.offset, tregion, r))
                {
                    continue;
                }
                let transfer = nvn::AliasTransfer {
                    image: &surface,
                    raw: &slice,
                    region: tregion,
                    mask: tregion.ranges(),
                    to_raw: false,
                    replica: None,
                };
                let _ = rec.insert_alias(&transfer);
            }
            inner.recent_writers.clear();
        }
        if let Some(entry) = inner.owners.get_mut(&id) {
            entry.cpu_raw_synced_gen = max_raw_gen;
            entry.raw_dirty = false;
            if !entry.is_dirty() {
                inner.dirty_targets.remove(&id);
            }
        }
        Ok(())
    }

    fn sync_image_to_raw_locked(
        inner: &mut Inner,
        rec: &mut DirectRecorder<'_>,
        id: u64,
    ) -> Result<bool, BootFault> {
        let Some((backing, surface, written_gen)) = inner
            .owners
            .get(&id)
            .and_then(|e| Some((e.backing.clone()?, e.surface.clone(), e.written_gen)))
        else {
            return Ok(false);
        };
        if !backing.pool.is_live() || written_gen == 0 {
            return Ok(false);
        }
        let already = inner
            .owners
            .get(&id)
            .is_some_and(|e| e.image_to_raw_synced_gen >= written_gen);
        if already {
            return Ok(false);
        }
        let slice = backing.pool.physical(backing.offset, backing.size)?;
        let Some(regions) = inner.owners.get_mut(&id).and_then(|e| e.tiling_regions()) else {
            return Ok(false);
        };
        for tregion in &regions {
            let transfer = nvn::AliasTransfer {
                image: &surface,
                raw: &slice,
                region: tregion,
                mask: tregion.ranges(),
                to_raw: true,
                replica: None,
            };
            rec.insert_alias(&transfer).map_err(fault)?;
        }
        if let Some(entry) = inner.owners.get_mut(&id) {
            entry.image_to_raw_synced_gen = written_gen;
        }
        inner.remove_unflushed(backing.pool_serial, id);
        Ok(true)
    }

    fn sync_pair_locked(
        inner: &mut Inner,
        rec: &mut DirectRecorder<'_>,
        src_id: u64,
        dst_id: u64,
    ) -> Result<(), BootFault> {
        if src_id == dst_id {
            return Ok(());
        }
        let (src_surf, src_meta, src_gen, src_to_raw_gen, src_backing) = {
            let Some(src) = inner.owners.get(&src_id) else {
                return Ok(());
            };
            let Some(sb) = &src.backing else {
                return Ok(());
            };
            (
                src.surface.clone(),
                src.meta,
                src.written_gen,
                src.image_to_raw_synced_gen,
                sb.clone(),
            )
        };
        if src_gen == 0 || !src_backing.pool.is_live() {
            return Ok(());
        }
        let (dst_surf, dst_meta, dst_written_gen, dst_synced_gen, dst_to_raw_gen, dst_backing) = {
            let Some(dst) = inner.owners.get(&dst_id) else {
                return Ok(());
            };
            let Some(db) = &dst.backing else {
                return Ok(());
            };
            (
                dst.surface.clone(),
                dst.meta,
                dst.written_gen,
                dst.synced_gen,
                dst.image_to_raw_synced_gen,
                db.clone(),
            )
        };
        if src_gen <= dst_written_gen
            || src_gen <= dst_synced_gen
            || !dst_backing.pool.is_live()
            || src_backing.pool_serial != dst_backing.pool_serial
        {
            if let Some(dst) = inner.owners.get_mut(&dst_id) {
                dst.pending_from = None;
                if !dst.is_dirty() {
                    inner.dirty_targets.remove(&dst_id);
                }
            }
            return Ok(());
        }
        let src_range = src_backing.range();
        let dst_range = dst_backing.range();
        if !alias_qualifies(&src_range, &src_meta, &dst_range, &dst_meta) {
            if let Some(dst) = inner.owners.get_mut(&dst_id) {
                dst.pending_from = None;
                if !dst.is_dirty() {
                    inner.dirty_targets.remove(&dst_id);
                }
            }
            return Ok(());
        }
        let src_regions = inner
            .owners
            .get_mut(&src_id)
            .and_then(|e| e.tiling_regions());
        let dst_regions = inner
            .owners
            .get_mut(&dst_id)
            .and_then(|e| e.tiling_regions());
        if let (Some(srs), Some(drs)) = (src_regions, dst_regions)
            && let (Ok(s_slice), Ok(d_slice)) = (
                src_backing
                    .pool
                    .physical(src_backing.offset, src_backing.size),
                dst_backing
                    .pool
                    .physical(dst_backing.offset, dst_backing.size),
            )
        {
            let s_base = src_backing.offset;
            let d_base = dst_backing.offset;
            let overlapping_srs: SmallVec<[&Arc<nvn::tiling::Region>; 4]> = srs
                .iter()
                .filter(|sr| region_overlaps_range(s_base, sr, &dst_range))
                .collect();
            let overlapping_drs: SmallVec<[&Arc<nvn::tiling::Region>; 4]> = drs
                .iter()
                .filter(|dr| region_overlaps_range(d_base, dr, &src_range))
                .collect();
            if overlapping_srs.is_empty() || overlapping_drs.is_empty() {
                if let Some(dst) = inner.owners.get_mut(&dst_id) {
                    dst.pending_from = None;
                    if !dst.is_dirty() {
                        inner.dirty_targets.remove(&dst_id);
                    }
                }
                return Ok(());
            }
            inner.recent_writers.clear();
            let mut replicas: SmallVec<[nvn::ImageReplica; 4]> = SmallVec::new();
            let mut unmatched_drs: SmallVec<[&Arc<nvn::tiling::Region>; 4]> = SmallVec::new();
            for &dr in &overlapping_drs {
                let mut matched = None;
                for &sr in &overlapping_srs {
                    if let Some(replica) = nvn::ImageReplica::qualify(
                        (&src_surf, &s_slice, sr),
                        (&dst_surf, &d_slice, dr),
                    ) {
                        matched = Some(replica);
                        break;
                    }
                }
                if let Some(replica) = matched {
                    replicas.push(replica);
                } else {
                    unmatched_drs.push(dr);
                }
            }
            rec.copy_image_replicas(&replicas).map_err(fault)?;
            if unmatched_drs.is_empty() {
                if let Some(dst) = inner.owners.get_mut(&dst_id) {
                    dst.pending_from = None;
                    dst.synced_gen = dst.synced_gen.max(src_gen);
                    if !dst.is_dirty() {
                        inner.dirty_targets.remove(&dst_id);
                    }
                }
                return Ok(());
            }
            let needed_srs: SmallVec<[&Arc<nvn::tiling::Region>; 4]> = overlapping_srs
                .iter()
                .copied()
                .filter(|sr| {
                    unmatched_drs
                        .iter()
                        .any(|dr| regions_overlap(s_base, sr, d_base, dr))
                })
                .collect();
            // Fallback: tiled -> raw -> tiled. If source only covers a sub-range of
            // a multi-subresource destination, preserve existing destination subresources first.
            let full_cover = src_range.start <= dst_range.start && src_range.end >= dst_range.end;
            if !full_cover && dst_written_gen > dst_to_raw_gen {
                for &dr in &unmatched_drs {
                    let dst_to_raw = nvn::AliasTransfer {
                        image: &dst_surf,
                        raw: &d_slice,
                        region: dr,
                        mask: dr.ranges(),
                        to_raw: true,
                        replica: None,
                    };
                    rec.insert_alias(&dst_to_raw).map_err(fault)?;
                }
                if unmatched_drs.len() == drs.len() {
                    if let Some(dst) = inner.owners.get_mut(&dst_id) {
                        dst.image_to_raw_synced_gen = dst_written_gen;
                    }
                    inner.remove_unflushed(dst_backing.pool_serial, dst_id);
                }
            }
            let src_raw_ok = if src_gen > src_to_raw_gen {
                let mut ok = true;
                for &sr in &needed_srs {
                    let to_raw = nvn::AliasTransfer {
                        image: &src_surf,
                        raw: &s_slice,
                        region: sr,
                        mask: sr.ranges(),
                        to_raw: true,
                        replica: None,
                    };
                    if rec.insert_alias(&to_raw).is_err() {
                        ok = false;
                        break;
                    }
                }
                if ok && needed_srs.len() == srs.len() {
                    if let Some(src) = inner.owners.get_mut(&src_id) {
                        src.image_to_raw_synced_gen = src_gen;
                    }
                    inner.remove_unflushed(src_backing.pool_serial, src_id);
                }
                ok
            } else {
                true
            };
            if src_raw_ok {
                let mut ok = true;
                for &dr in &unmatched_drs {
                    let from_raw = nvn::AliasTransfer {
                        image: &dst_surf,
                        raw: &d_slice,
                        region: dr,
                        mask: dr.ranges(),
                        to_raw: false,
                        replica: None,
                    };
                    if rec.insert_alias(&from_raw).is_err() {
                        ok = false;
                        break;
                    }
                }
                if ok && let Some(dst) = inner.owners.get_mut(&dst_id) {
                    dst.synced_gen = dst.synced_gen.max(src_gen);
                }
            }
        }
        if let Some(dst) = inner.owners.get_mut(&dst_id) {
            dst.pending_from = None;
            if !dst.is_dirty() {
                inner.dirty_targets.remove(&dst_id);
            }
        }
        Ok(())
    }

    pub(in crate::graphics::guest_memory) fn retire_pool(&self, pool_serial: u64) {
        let Ok(mut inner) = self.inner.lock() else {
            return;
        };
        inner.recent_writers.clear();
        inner.dirty_raw.remove(&pool_serial);
        inner.unflushed_to_raw.remove(&pool_serial);
        let backing_ids = inner
            .by_backing_pool
            .remove(&pool_serial)
            .unwrap_or_default();
        if !backing_ids.is_empty() {
            inner.bump_image_pools_gen();
        }
        for id in backing_ids {
            inner.remove_image(id);
        }
        let extra_retire: Vec<u64> = inner
            .owners
            .iter()
            .filter_map(|(&id, e)| {
                (e.pool.serial == pool_serial
                    || e.backing
                        .as_ref()
                        .is_some_and(|b| b.pool_serial == pool_serial))
                .then_some(id)
            })
            .collect();
        for id in extra_retire {
            inner.remove_image(id);
        }
        self.has_linear_r8
            .store(!inner.linear_r8_ids.is_empty(), Ordering::Release);
        self.refresh_atomics(&inner);
    }

    pub(in crate::graphics::guest_memory) fn mapping_changed(
        &self,
        va_range: Range<u64>,
    ) -> Result<(), BootFault> {
        let mut inner = self.inner.lock().map_err(fault)?;
        for id in inner.virtual_ids.clone() {
            let overlaps = if let Some(entry) = inner.owners.get_mut(&id) {
                let start = entry.storage;
                let end = start.saturating_add(entry.layout.size);
                if start < va_range.end && va_range.start < end {
                    entry.scene_key = None;
                    entry.remapped = true;
                    true
                } else {
                    false
                }
            } else {
                false
            };
            if overlaps {
                inner.dirty_virtual_backings.insert(id);
            }
        }
        Ok(())
    }

    pub(super) fn scene_identity(
        &self,
        geometry: pool::GeometryPools<'_>,
        surface: &nvn::Surface,
    ) -> Result<Option<SceneImageKey>, BootFault> {
        let mut inner = self.inner.lock().map_err(fault)?;
        let Some(owner) = inner.owners.get_mut(&surface.identity()) else {
            return Ok(None);
        };
        if !owner.pool.is_live() {
            return Err(fault("FSR cannot consume a retired NVN texture backing"));
        }
        let revision = geometry.revision;
        if let Some((version, key)) = owner.scene_key
            && version == revision
        {
            return Ok(key);
        }
        let key = geometry
            .index
            .contiguous_storage(&owner.pool, owner.storage, owner.layout.size)
            .map(|span| SceneImageKey {
                backing: span.pool.address,
                generation: span.pool.serial,
                offset: span.offset,
                size: span.bytes,
            });
        owner.scene_key = Some((revision, key));
        Ok(key)
    }
}

fn hash_linear_bytes(bytes: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64 ^ (bytes.len() as u64);
    let mut chunks = bytes.chunks_exact(8);
    for chunk in &mut chunks {
        let word = u64::from_le_bytes(chunk.try_into().unwrap());
        h = (h ^ word).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
    for &b in chunks.remainder() {
        h = (h ^ u64::from(b)).wrapping_mul(0x1000_0000_01b3);
    }
    (h ^ (h >> 32)).max(1)
}
