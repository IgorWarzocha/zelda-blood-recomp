//! Texture layout receipts follow the renderer surface incarnation, not SDK
//! object addresses. No image bytes are read until a real CPU observer.
use super::{
    pool::{GeometryPools, Index, Pool, Pools},
    texture::native_raw_layout,
    *,
};
use memory::PAGE_SIZE;
use nvn::guest_layout::{self, Layout, TexDesc};
use std::{
    collections::{BTreeMap, HashMap},
    ops::Range,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicU64, Ordering},
    },
};
mod alias_geometry;
mod aliases;
mod initial;
mod linear;
pub(super) use linear::{LinearInput, Refresh};
mod intervals;
mod mapping;
pub(super) use intervals::{Covering, HoleCursor, Intervals};
pub(super) use mapping::Proof as MappingProof;
mod owners;
mod packing;
mod storage_identity {
    use super::*;

    /// Canonical address identifies the physical pool, not a virtual wrapper or
    /// a Vulkan view. Reusing that address never reuses the pool incarnation.
    #[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
    pub(in crate::graphics) struct SceneImageKey {
        pub backing: u64,
        pub generation: u64,
        pub offset: u64,
        pub size: u64,
    }

    impl Resources {
        pub(in crate::graphics) fn scene_image_key(
            &self,
            surface: &nvn::Surface,
        ) -> Result<Option<SceneImageKey>, BootFault> {
            self.images.scene_identity(&self.pools, surface)
        }
    }

    impl Registry {
        fn scene_identity(
            &self,
            pools: &Pools,
            surface: &nvn::Surface,
        ) -> Result<Option<SceneImageKey>, BootFault> {
            let mut entries = self.0.lock().map_err(fault)?;
            let Some(owner) = entries.owners.get_mut(&surface.identity()) else {
                return Ok(None);
            };
            if !owner.pool.is_live() {
                return Err(fault("FSR cannot consume a retired NVN texture backing"));
            }
            let revision = owner.mapping.number();
            if let Some((version, key)) = owner.scene_key
                && version == revision
            {
                return Ok(key);
            }
            let key = pools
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
}
pub(super) use aliases::{
    AliasBatch, AliasPoint, AliasPoints, AliasPrefix, Aliases, LinkImages, LinkImagesCache,
};
pub(in crate::graphics::guest_memory) use aliases::{HostReleases, HostVisible};
pub(super) use packing::Packing;
pub(in crate::graphics) use storage_identity::SceneImageKey;

/// RAII token keeping a direct-heap-registered `Surface` tracked in `Registry`
/// so overlapping writes synchronize into it. Dropping removes it cleanly.
pub(in crate::graphics::guest_memory) struct DirectSurfaceRegistration {
    registry: Registry,
    surface_id: u64,
}

impl Drop for DirectSurfaceRegistration {
    fn drop(&mut self) {
        if let Ok(mut entries) = self.registry.0.lock() {
            entries.unregister_direct_surface(self.surface_id);
        }
    }
}

const RECENT_INSTALLS_CAP: usize = 1024;

pub(super) struct RecentInstalls {
    epochs: [AtomicU64; RECENT_INSTALLS_CAP],
    surfaces: [AtomicU64; RECENT_INSTALLS_CAP],
}

impl Default for RecentInstalls {
    fn default() -> Self {
        Self {
            epochs: [const { AtomicU64::new(0) }; RECENT_INSTALLS_CAP],
            surfaces: [const { AtomicU64::new(0) }; RECENT_INSTALLS_CAP],
        }
    }
}

impl RecentInstalls {
    #[inline]
    pub(super) fn record(&self, epoch: u64, surface_id: u64) {
        let slot = (epoch as usize) & (RECENT_INSTALLS_CAP - 1);
        // Seqlock write: invalidate epoch before mutating payload, then publish epoch.
        self.epochs[slot].store(0, Ordering::Release);
        std::sync::atomic::fence(Ordering::Release);
        self.surfaces[slot].store(surface_id, Ordering::Release);
        self.epochs[slot].store(epoch, Ordering::Release);
    }

    /// Returns `Some(true)` if any surface in `missing_surfaces` was installed in
    /// `(since_epoch, current_epoch]`, `Some(false)` if proven none were, or `None`
    /// if the ring buffer wrapped / raced and caller should check `owners`.
    pub(super) fn any_installed_since(
        &self,
        since_epoch: u64,
        current_epoch: u64,
        missing_surfaces: &[u64],
    ) -> Option<bool> {
        if missing_surfaces.is_empty() || current_epoch <= since_epoch {
            return Some(false);
        }
        let delta = current_epoch - since_epoch;
        if delta > RECENT_INSTALLS_CAP as u64 {
            return None;
        }
        for e in (since_epoch + 1)..=current_epoch {
            let slot = (e as usize) & (RECENT_INSTALLS_CAP - 1);
            if self.epochs[slot].load(Ordering::Acquire) != e {
                return None;
            }
            let surf = self.surfaces[slot].load(Ordering::Acquire);
            std::sync::atomic::fence(Ordering::Acquire);
            if self.epochs[slot].load(Ordering::Relaxed) != e {
                return None;
            }
            if surf != 0 && missing_surfaces.binary_search(&surf).is_ok() {
                return Some(true);
            }
        }
        Some(false)
    }
}

#[derive(Clone)]
pub(super) struct Registry(
    Arc<Mutex<Entries>>,
    Arc<initial::Pending>,
    Arc<AtomicU64>,
    Arc<RecentInstalls>,
);

impl Default for Registry {
    fn default() -> Self {
        let entries = Entries::default();
        let epoch = entries.published_epoch.clone();
        let recent = entries.recent_installs.clone();
        Self(Arc::new(Mutex::new(entries)), Arc::default(), epoch, recent)
    }
}

#[derive(Clone, Copy)]
struct DirectMeta {
    vk_format: nvn::abi::Format,
    bytes_per_block: u8,
    samples: u8,
    compressed: bool,
    depth_stencil: bool,
    has_subresources: bool,
    width: u32,
    height: u32,
    depth: u32,
    layout_size: u64,
    storage: u64,
}

impl DirectMeta {
    fn from_owner(owner: &Owner) -> Self {
        let info = guest_layout::format_info(owner.desc.format).ok();
        Self {
            vk_format: info
                .as_ref()
                .map_or(nvn::abi::Format::UNDEFINED, |i| i.format),
            bytes_per_block: info
                .as_ref()
                .map_or(0, |i| u8::try_from(i.block.bytes).unwrap_or(0)),
            samples: u8::try_from(owner.desc.samples).unwrap_or(1),
            compressed: info
                .as_ref()
                .is_some_and(|i| i.block.width > 1 || i.block.height > 1),
            depth_stencil: info.as_ref().is_some_and(|i| i.depth || i.stencil),
            has_subresources: owner.desc.levels > 1
                || owner.layout.layers > 1
                || owner.desc.depth > 1,
            width: owner.desc.width,
            height: owner.desc.height,
            depth: owner.desc.depth,
            layout_size: owner.layout.size,
            storage: owner.storage,
        }
    }

    #[inline]
    fn depth_color_compat(depth: nvn::abi::Format, color: nvn::abi::Format) -> bool {
        use nvn::abi::Format as F;
        match depth {
            F::D32_SFLOAT => matches!(color, F::R32_SFLOAT | F::R32_UINT | F::R32_SINT),
            F::D16_UNORM => matches!(
                color,
                F::R16_UNORM | F::R16_SNORM | F::R16_UINT | F::R16_SINT | F::R16_SFLOAT
            ),
            _ => false,
        }
    }

    #[inline]
    fn subresource_contained(inner: Self, outer: Self) -> bool {
        outer.has_subresources
            && inner.storage > outer.storage
            && inner
                .storage
                .checked_add(inner.layout_size)
                .is_some_and(|inner_end| {
                    outer
                        .storage
                        .checked_add(outer.layout_size)
                        .is_some_and(|outer_end| inner_end <= outer_end)
                })
            && inner.width <= outer.width
            && inner.height <= outer.height
    }

    #[inline]
    fn compatible_with_gpu_writer(self, writer: Self) -> bool {
        if self.bytes_per_block == 0 || writer.bytes_per_block == 0 {
            return true;
        }
        if self.compressed || writer.compressed {
            return false;
        }
        if self.bytes_per_block != writer.bytes_per_block || self.samples != writer.samples {
            return false;
        }
        if self.vk_format == nvn::abi::Format::B10G11R11_UFLOAT_PACK32
            && writer.vk_format == nvn::abi::Format::B10G11R11_UFLOAT_PACK32
        {
            return if self.storage == writer.storage {
                self.width == writer.width
                    && self.height == writer.height
                    && self.depth == writer.depth
                    && (self.layout_size == writer.layout_size
                        || self.has_subresources
                        || writer.has_subresources)
            } else {
                Self::subresource_contained(self, writer)
                    || Self::subresource_contained(writer, self)
            };
        }
        if (
            self.storage,
            self.width,
            self.height,
            self.depth,
            self.layout_size,
        ) != (
            writer.storage,
            writer.width,
            writer.height,
            writer.depth,
            writer.layout_size,
        ) {
            return false;
        }
        if self.depth_stencil || writer.depth_stencil {
            return self.vk_format == writer.vk_format
                || Self::depth_color_compat(self.vk_format, writer.vk_format)
                || Self::depth_color_compat(writer.vk_format, self.vk_format);
        }
        true
    }
}

#[derive(Default)]
struct DirectSizeClass {
    entries: Vec<(u64, u64, u64, DirectMeta)>,
    min_start: u64,
    max_end: u64,
}

impl DirectSizeClass {
    #[inline]
    fn size_class(lo: u64, hi: u64) -> usize {
        hi.saturating_sub(lo)
            .saturating_sub(1)
            .checked_ilog2()
            .map_or(0, |v| (v + 1).min(63) as usize)
    }

    fn insert(&mut self, lo: u64, hi: u64, id: u64, meta: DirectMeta) {
        let pos = self.entries.partition_point(|&(a, _, _, _)| a <= lo);
        self.entries.insert(pos, (lo, hi, id, meta));
        if self.entries.len() == 1 {
            self.min_start = lo;
            self.max_end = hi;
        } else {
            self.min_start = self.min_start.min(lo);
            self.max_end = self.max_end.max(hi);
        }
    }

    fn remove_surface(&mut self, id: u64) -> bool {
        let before = self.entries.len();
        self.entries.retain(|&(_, _, sid, _)| sid != id);
        if self.entries.len() == before {
            return false;
        }
        if let Some(first) = self.entries.first() {
            self.min_start = first.0;
            self.max_end = self.entries.iter().map(|&(_, hi, _, _)| hi).max().unwrap_or(0);
        } else {
            self.min_start = 0;
            self.max_end = 0;
        }
        true
    }
}

struct DirectPoolEntries {
    classes: [Option<DirectSizeClass>; 64],
    classes_mask: u64,
    chunks: aliases::ImageChunkMap,
}

impl Default for DirectPoolEntries {
    fn default() -> Self {
        Self {
            classes: [const { None }; 64],
            classes_mask: 0,
            chunks: aliases::ImageChunkMap::default(),
        }
    }
}

impl DirectPoolEntries {
    #[inline]
    fn is_empty(&self) -> bool {
        self.classes_mask == 0
    }

    fn insert(&mut self, lo: u64, hi: u64, id: u64, meta: DirectMeta) {
        let p = DirectSizeClass::size_class(lo, hi);
        self.classes[p]
            .get_or_insert_with(DirectSizeClass::default)
            .insert(lo, hi, id, meta);
        self.classes_mask |= 1u64 << p;
        self.chunks.mark_range(lo, hi);
    }

    fn remove_surface(&mut self, id: u64) {
        let mut mask = self.classes_mask;
        let mut removed = false;
        while mask != 0 {
            let p = mask.trailing_zeros() as usize;
            mask &= mask - 1;
            if let Some(bucket) = self.classes[p].as_mut()
                && bucket.remove_surface(id)
            {
                removed = true;
                if bucket.entries.is_empty() {
                    self.classes[p] = None;
                    self.classes_mask &= !(1u64 << p);
                }
            }
        }
        if removed {
            self.chunks.clear();
            let mut m = self.classes_mask;
            while m != 0 {
                let p = m.trailing_zeros() as usize;
                m &= m - 1;
                if let Some(bucket) = &self.classes[p] {
                    for &(lo, hi, _, _) in &bucket.entries {
                        self.chunks.mark_range(lo, hi);
                    }
                }
            }
        }
    }

    fn overlaps_sorted(
        &self,
        ranges: &[Range<u64>],
        exclude: Option<u64>,
        writer_meta: Option<DirectMeta>,
    ) -> bool {
        if self.classes_mask == 0 || ranges.is_empty() {
            return false;
        }
        let env_start = ranges.first().unwrap().start;
        let env_end = ranges.last().unwrap().end;
        if ranges.len() > 4 && env_end.saturating_sub(env_start) <= 64 * 1024 * 1024 {
            if !self.chunks.may_overlap_range(env_start, env_end) {
                return false;
            }
            let mut mask = self.classes_mask;
            while mask != 0 {
                let p = mask.trailing_zeros();
                mask &= mask - 1;
                let bucket = self.classes[p as usize].as_ref().unwrap();
                if env_end <= bucket.min_start || env_start >= bucket.max_end {
                    continue;
                }
                let max = 1u64.checked_shl(p).unwrap_or(u64::MAX);
                let first = env_start.saturating_sub(max.saturating_sub(1));
                let lo = bucket.entries.partition_point(|&(s, _, _, _)| s < first);
                for &(s, e, sid, meta) in &bucket.entries[lo..] {
                    if s >= env_end {
                        break;
                    }
                    if e > env_start
                        && Some(sid) != exclude
                        && writer_meta.is_none_or(|w| meta.compatible_with_gpu_writer(w))
                    {
                        let r_pos = ranges.partition_point(|r| r.end <= s);
                        if ranges.get(r_pos).is_some_and(|r| r.start < e) {
                            return true;
                        }
                    }
                }
            }
            return false;
        }
        for r in ranges {
            if r.is_empty() || !self.chunks.may_overlap_range(r.start, r.end) {
                continue;
            }
            let mut mask = self.classes_mask;
            while mask != 0 {
                let p = mask.trailing_zeros();
                mask &= mask - 1;
                let bucket = self.classes[p as usize].as_ref().unwrap();
                if r.end <= bucket.min_start || r.start >= bucket.max_end {
                    continue;
                }
                let max = 1u64.checked_shl(p).unwrap_or(u64::MAX);
                let first = r.start.saturating_sub(max.saturating_sub(1));
                let lo = bucket.entries.partition_point(|&(s, _, _, _)| s < first);
                for &(s, e, sid, meta) in &bucket.entries[lo..] {
                    if s >= r.end {
                        break;
                    }
                    if e > r.start
                        && Some(sid) != exclude
                        && writer_meta.is_none_or(|w| meta.compatible_with_gpu_writer(w))
                    {
                        return true;
                    }
                }
            }
        }
        false
    }

    fn collect_candidates_sorted(
        &self,
        ranges: &[Range<u64>],
        exclude: Option<u64>,
        writer_meta: Option<DirectMeta>,
        candidates: &mut smallvec::SmallVec<[u64; 8]>,
    ) {
        if self.classes_mask == 0 || ranges.is_empty() {
            return;
        }
        let env_start = ranges.first().unwrap().start;
        let env_end = ranges.last().unwrap().end;
        if ranges.len() > 4 && env_end.saturating_sub(env_start) <= 64 * 1024 * 1024 {
            if !self.chunks.may_overlap_range(env_start, env_end) {
                return;
            }
            let mut mask = self.classes_mask;
            while mask != 0 {
                let p = mask.trailing_zeros();
                mask &= mask - 1;
                let bucket = self.classes[p as usize].as_ref().unwrap();
                if env_end <= bucket.min_start || env_start >= bucket.max_end {
                    continue;
                }
                let max = 1u64.checked_shl(p).unwrap_or(u64::MAX);
                let first = env_start.saturating_sub(max.saturating_sub(1));
                let lo = bucket.entries.partition_point(|&(s, _, _, _)| s < first);
                for &(s, e, sid, meta) in &bucket.entries[lo..] {
                    if s >= env_end {
                        break;
                    }
                    if e > env_start
                        && Some(sid) != exclude
                        && writer_meta.is_none_or(|w| meta.compatible_with_gpu_writer(w))
                        && !candidates.contains(&sid)
                    {
                        let r_pos = ranges.partition_point(|r| r.end <= s);
                        if ranges.get(r_pos).is_some_and(|r| r.start < e) {
                            candidates.push(sid);
                        }
                    }
                }
            }
            return;
        }
        for r in ranges {
            if r.is_empty() || !self.chunks.may_overlap_range(r.start, r.end) {
                continue;
            }
            let mut mask = self.classes_mask;
            while mask != 0 {
                let p = mask.trailing_zeros();
                mask &= mask - 1;
                let bucket = self.classes[p as usize].as_ref().unwrap();
                if r.end <= bucket.min_start || r.start >= bucket.max_end {
                    continue;
                }
                let max = 1u64.checked_shl(p).unwrap_or(u64::MAX);
                let first = r.start.saturating_sub(max.saturating_sub(1));
                let lo = bucket.entries.partition_point(|&(s, _, _, _)| s < first);
                for &(s, e, sid, meta) in &bucket.entries[lo..] {
                    if s >= r.end {
                        break;
                    }
                    if e > r.start
                        && Some(sid) != exclude
                        && writer_meta.is_none_or(|w| meta.compatible_with_gpu_writer(w))
                        && !candidates.contains(&sid)
                    {
                        candidates.push(sid);
                    }
                }
            }
        }
    }
}

#[derive(Default)]
pub(super) struct Entries {
    effects: aliases::EffectCache,
    pub(super) owners: platform::fast_hash::FastHashMap<u64, Owner>,
    owner_index: owners::Index,
    /// Direct-heap surfaces keyed by backing physical pool serial, sorted by `phys_start`.
    direct_by_pool: BTreeMap<u64, DirectPoolEntries>,
    /// Virtual-pool direct-heap surface IDs needing physical span resolution into `direct_by_pool`.
    direct_virtual_dirty: Vec<u64>,
    /// Surface IDs registered in the direct heap whose prior overlapping writes have not yet synced.
    newly_registered_direct: Vec<u64>,
    /// Live pitch-linear R8 glyph/text atlas surface IDs (`owner.linear.is_some()`).
    linear_surfaces: Vec<u64>,
    // Installation and retirement share the original owner generation.
    installs: u64,
    published_epoch: Arc<AtomicU64>,
    recent_installs: Arc<RecentInstalls>,
}

pub(super) struct Owner {
    pub(super) surface: nvn::WeakSurface,
    life: Weak<dyn Send + Sync>,
    desc: TexDesc,
    pub(super) layout: Layout,
    pub(super) storage: u64,
    pub(super) pool: Arc<Pool>,
    linear: Option<Arc<LinearInput>>,
    geometry: platform::fast_hash::FastHashMap<RegionKey, Arc<Geometry>>,
    scene_key: Option<(u64, Option<SceneImageKey>)>,
    aliases: alias_geometry::Cache,
    mapping: mapping::Epoch,
    direct_registrations: u32,
    direct_regions: smallvec::SmallVec<[nvn::TextureRegion; 2]>,
    direct_backing_pools: smallvec::SmallVec<[u64; 4]>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct RegionKey {
    pub surface: u64,
    mip: u32,
    layer: u32,
    aspects: u32,
    offset: [u32; 3],
    extent: [u32; 3],
}

impl RegionKey {
    fn new(id: u64, r: nvn::TextureRegion) -> Self {
        Self {
            surface: id,
            mip: r.level,
            layer: r.layer,
            aspects: r.aspects.as_raw(),
            offset: r.offset,
            extent: r.extent,
        }
    }
}

struct Geometry {
    map_revision: u64,
    bytes: usize,
    pages: Vec<(u64, Arc<[ImagePart]>)>,
    packing: Packing,
}

pub(super) struct ImagePart {
    pub cpu: Range<u64>,
    pub packed: usize,
}

pub(super) struct ImageRead {
    pub surface: nvn::Surface,
    pub region: nvn::TextureRegion,
    pub key: RegionKey,
    pub bytes: usize,
    pub packing: Packing,
}

#[derive(Clone)]
pub(super) struct ImagePage {
    pub read: Arc<ImageRead>,
    pub parts: Arc<[ImagePart]>,
}

impl Registry {
    pub(super) fn install_epoch(&self) -> u64 {
        self.2.load(Ordering::Acquire)
    }

    pub(super) fn any_installed_since(
        &self,
        since_epoch: u64,
        current_epoch: u64,
        missing_surfaces: &[u64],
    ) -> bool {
        if let Some(installed) =
            self.3
                .any_installed_since(since_epoch, current_epoch, missing_surfaces)
        {
            return installed;
        }
        // Ring buffer wrapped on a long-lived cached plan: check exact owners
        // directly instead of triggering a full synchronous `Plan::build`.
        match self.0.lock() {
            Ok(entries) => missing_surfaces
                .iter()
                .any(|sid| entries.owners.contains_key(sid)),
            Err(_) => true,
        }
    }

    pub(super) fn entries(&self) -> Result<std::sync::MutexGuard<'_, Entries>, BootFault> {
        self.0.lock().map_err(fault)
    }

    pub(super) fn try_entries(&self) -> Option<std::sync::MutexGuard<'_, Entries>> {
        self.0.try_lock().ok()
    }

    pub fn retire_imports(&self, pool: u64) -> Result<(), BootFault> {
        self.1.retire(pool)
    }

    pub(in crate::graphics::guest_memory) fn register_direct_surface(
        &self,
        surface: &nvn::Surface,
        regions: smallvec::SmallVec<[nvn::TextureRegion; 2]>,
    ) -> Result<DirectSurfaceRegistration, BootFault> {
        let id = surface.identity();
        let mut set = self.0.lock().map_err(fault)?;
        set.register_direct_surface(id, regions);
        drop(set);
        Ok(DirectSurfaceRegistration {
            registry: self.clone(),
            surface_id: id,
        })
    }

    pub fn install(
        &self,
        surface: &nvn::Surface,
        desc: TexDesc,
        layout: Layout,
        storage: u64,
        pool: Arc<Pool>,
        guarded: bool,
        linear: Option<Arc<LinearInput>>,
    ) -> Result<(), BootFault> {
        let (id, life) = surface.lifetime_key();
        if guarded {
            self.1
                .register(id, life.clone(), &pool, storage, layout.size)?;
        }
        let mut set = self.0.lock().map_err(fault)?;
        set.installs = set.installs.wrapping_add(1);
        if set.installs % 64 == 0 {
            set.prune_owners();
        }
        let has_linear = linear.is_some();
        set.insert_owner(
            id,
            Owner {
                surface: surface.downgrade(),
                life,
                desc,
                layout,
                storage,
                linear,
                mapping: mapping::Epoch::new(),
                pool,
                geometry: platform::fast_hash::FastHashMap::default(),
                scene_key: None,
                aliases: Default::default(),
                direct_registrations: 0,
                direct_regions: smallvec::SmallVec::new(),
                direct_backing_pools: smallvec::SmallVec::new(),
            },
        );
        if has_linear && !set.linear_surfaces.contains(&id) {
            set.linear_surfaces.push(id);
        }
        set.recent_installs.record(set.installs, id);
        set.published_epoch.store(set.installs, Ordering::Release);
        Ok(())
    }
}

impl Entries {
    fn remove_direct_from_pools(
        direct_by_pool: &mut BTreeMap<u64, DirectPoolEntries>,
        direct_virtual_dirty: &mut Vec<u64>,
        id: u64,
        backing_pools: &mut smallvec::SmallVec<[u64; 4]>,
    ) {
        for serial in backing_pools.drain(..) {
            if let Some(list) = direct_by_pool.get_mut(&serial) {
                list.remove_surface(id);
                if list.is_empty() {
                    direct_by_pool.remove(&serial);
                }
            }
        }
        direct_virtual_dirty.retain(|&s| s != id);
    }

    fn insert_direct_span(
        direct_by_pool: &mut BTreeMap<u64, DirectPoolEntries>,
        backing_pools: &mut smallvec::SmallVec<[u64; 4]>,
        pool_serial: u64,
        start: u64,
        end: u64,
        id: u64,
        meta: DirectMeta,
    ) {
        direct_by_pool
            .entry(pool_serial)
            .or_default()
            .insert(start, end, id, meta);
        if !backing_pools.contains(&pool_serial) {
            backing_pools.push(pool_serial);
        }
    }

    fn refresh_direct_virtual(&mut self, pools: &Index) {
        if self.direct_virtual_dirty.is_empty() {
            return;
        }
        let dirty = std::mem::take(&mut self.direct_virtual_dirty);
        for id in dirty {
            let Some(owner) = self.owners.get_mut(&id) else {
                continue;
            };
            Self::remove_direct_from_pools(
                &mut self.direct_by_pool,
                &mut self.direct_virtual_dirty,
                id,
                &mut owner.direct_backing_pools,
            );
            if owner.direct_registrations == 0 || !owner.pool.is_live() {
                continue;
            }
            let meta = DirectMeta::from_owner(owner);
            if !owner.pool.is_virtual() {
                if let Some((start, end)) = owner.pool.physical_range().and_then(|phys| {
                    let offset = owner.storage.checked_sub(owner.pool.address)?;
                    let start = phys.start.checked_add(offset)?;
                    let end = start.checked_add(owner.layout.size)?;
                    Some((start, end))
                }) {
                    Self::insert_direct_span(
                        &mut self.direct_by_pool,
                        &mut owner.direct_backing_pools,
                        owner.pool.serial,
                        start,
                        end,
                        id,
                        meta,
                    );
                }
                continue;
            }
            for span in pools.device_backings(&owner.pool, owner.storage, owner.layout.size) {
                let Some(phys) = span.pool.physical_range() else {
                    continue;
                };
                let Some(start) = phys.start.checked_add(span.offset) else {
                    continue;
                };
                let Some(end) = start.checked_add(span.bytes) else {
                    continue;
                };
                Self::insert_direct_span(
                    &mut self.direct_by_pool,
                    &mut owner.direct_backing_pools,
                    span.pool.serial,
                    start,
                    end,
                    id,
                    meta,
                );
            }
        }
    }

    fn register_direct_surface(
        &mut self,
        id: u64,
        regions: smallvec::SmallVec<[nvn::TextureRegion; 2]>,
    ) {
        let Some(owner) = self.owners.get_mut(&id) else {
            return;
        };
        let first = owner.direct_registrations == 0;
        owner.direct_registrations = owner.direct_registrations.saturating_add(1);
        for region in regions {
            if !owner.direct_regions.contains(&region) {
                owner.direct_regions.push(region);
            }
        }
        let is_virtual = owner.pool.is_virtual();
        let pool_serial = owner.pool.serial;
        let meta = DirectMeta::from_owner(owner);
        let phys_bounds = (!is_virtual)
            .then(|| owner.pool.physical_range())
            .flatten()
            .and_then(|phys| {
                let offset = owner.storage.checked_sub(owner.pool.address)?;
                let start = phys.start.checked_add(offset)?;
                let end = start.checked_add(owner.layout.size)?;
                Some((start, end))
            });
        if first {
            if let Some((start, end)) = phys_bounds {
                Self::insert_direct_span(
                    &mut self.direct_by_pool,
                    &mut owner.direct_backing_pools,
                    pool_serial,
                    start,
                    end,
                    id,
                    meta,
                );
            } else if is_virtual && !self.direct_virtual_dirty.contains(&id) {
                self.direct_virtual_dirty.push(id);
            }
        }
        if !self.newly_registered_direct.contains(&id) {
            self.newly_registered_direct.push(id);
        }
    }

    fn unregister_direct_surface(&mut self, id: u64) {
        let Some(owner) = self.owners.get_mut(&id) else {
            return;
        };
        owner.direct_registrations = owner.direct_registrations.saturating_sub(1);
        if owner.direct_registrations == 0 {
            owner.direct_regions.clear();
            Self::remove_direct_from_pools(
                &mut self.direct_by_pool,
                &mut self.direct_virtual_dirty,
                id,
                &mut owner.direct_backing_pools,
            );
        }
    }

    pub(super) fn take_newly_registered_direct(&mut self) -> Vec<u64> {
        std::mem::take(&mut self.newly_registered_direct)
    }

    pub(super) fn has_newly_registered_direct(&self) -> bool {
        !self.newly_registered_direct.is_empty()
    }

    pub(super) fn live_linear_inputs(&mut self) -> Vec<(nvn::Surface, Arc<LinearInput>)> {
        if self.linear_surfaces.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::new();
        let owners = &self.owners;
        self.linear_surfaces.retain(|&id| {
            let Some(owner) = owners.get(&id) else {
                return false;
            };
            let Some(surface) = owner.surface.upgrade() else {
                return false;
            };
            if let Some(linear) = &owner.linear {
                out.push((surface, linear.clone()));
                true
            } else {
                false
            }
        });
        out
    }

    pub(super) fn has_direct_overlap_for_writer(
        &mut self,
        pools: &Index,
        writer_surface: u64,
        ranges: &[Range<u64>],
    ) -> bool {
        let writer_meta = self.owners.get(&writer_surface).map(DirectMeta::from_owner);
        self.has_direct_overlap_inner(pools, ranges, Some(writer_surface), writer_meta)
    }

    pub(super) fn has_direct_overlap_for_ranges(
        &mut self,
        pools: &Index,
        ranges: &[Range<u64>],
        exclude_surface: Option<u64>,
    ) -> bool {
        self.has_direct_overlap_inner(pools, ranges, exclude_surface, None)
    }

    fn has_direct_overlap_inner(
        &mut self,
        pools: &Index,
        ranges: &[Range<u64>],
        exclude_surface: Option<u64>,
        writer_meta: Option<DirectMeta>,
    ) -> bool {
        if ranges.is_empty() {
            return false;
        }
        self.refresh_direct_virtual(pools);
        if self.direct_by_pool.is_empty() {
            return false;
        }
        let phys = pools.physical_ranges();
        let mut r_idx = 0usize;
        let mut p_idx = 0usize;
        while r_idx < ranges.len() && p_idx < phys.len() {
            let r_start = ranges[r_idx].start;
            let r_end = ranges[r_idx].end;
            if r_start >= r_end {
                r_idx += 1;
                continue;
            }
            if phys[p_idx].1 <= r_start {
                p_idx += phys[p_idx..].partition_point(|&(_, e, _)| e <= r_start);
                continue;
            }
            let (p_start, p_end, serial) = phys[p_idx];
            if r_end <= p_start {
                r_idx += ranges[r_idx..].partition_point(|r| r.end <= p_start);
                continue;
            }
            // Collect contiguous ranges overlapping `[p_start, p_end)`.
            let sub_start = r_idx;
            let mut sub_end = r_idx + 1;
            while sub_end < ranges.len() && ranges[sub_end].start < p_end {
                sub_end += 1;
            }
            if let Some(list) = self.direct_by_pool.get(&serial)
                && list.overlaps_sorted(&ranges[sub_start..sub_end], exclude_surface, writer_meta)
            {
                return true;
            }
            // A range spanning past `p_end` also overlaps the next pool.
            if ranges[sub_end - 1].end <= p_end {
                r_idx = sub_end;
            } else {
                r_idx = sub_end - 1;
            }
            p_idx += 1;
        }
        false
    }

    fn overlapping_direct_images_for_writer(
        &mut self,
        pools: &Index,
        writer_surface: u64,
        ranges: &[Range<u64>],
    ) -> Result<Vec<aliases::Image>, BootFault> {
        let writer_meta = self.owners.get(&writer_surface).map(DirectMeta::from_owner);
        self.overlapping_direct_images_inner(pools, ranges, Some(writer_surface), writer_meta)
    }

    fn overlapping_direct_images(
        &mut self,
        pools: &Index,
        ranges: &[Range<u64>],
        exclude_surface: Option<u64>,
    ) -> Result<Vec<aliases::Image>, BootFault> {
        self.overlapping_direct_images_inner(pools, ranges, exclude_surface, None)
    }

    fn overlapping_direct_images_inner(
        &mut self,
        pools: &Index,
        ranges: &[Range<u64>],
        exclude_surface: Option<u64>,
        writer_meta: Option<DirectMeta>,
    ) -> Result<Vec<aliases::Image>, BootFault> {
        if ranges.is_empty() {
            return Ok(Vec::new());
        }
        self.refresh_direct_virtual(pools);
        if self.direct_by_pool.is_empty() {
            return Ok(Vec::new());
        }
        let mut candidates: smallvec::SmallVec<[u64; 8]> = smallvec::SmallVec::new();
        let phys = pools.physical_ranges();
        let mut r_idx = 0usize;
        let mut p_idx = 0usize;
        while r_idx < ranges.len() && p_idx < phys.len() {
            let r_start = ranges[r_idx].start;
            let r_end = ranges[r_idx].end;
            if r_start >= r_end {
                r_idx += 1;
                continue;
            }
            if phys[p_idx].1 <= r_start {
                p_idx += phys[p_idx..].partition_point(|&(_, e, _)| e <= r_start);
                continue;
            }
            let (p_start, p_end, serial) = phys[p_idx];
            if r_end <= p_start {
                r_idx += ranges[r_idx..].partition_point(|r| r.end <= p_start);
                continue;
            }
            let sub_start = r_idx;
            let mut sub_end = r_idx + 1;
            while sub_end < ranges.len() && ranges[sub_end].start < p_end {
                sub_end += 1;
            }
            if let Some(list) = self.direct_by_pool.get(&serial) {
                list.collect_candidates_sorted(
                    &ranges[sub_start..sub_end],
                    exclude_surface,
                    writer_meta,
                    &mut candidates,
                );
            }
            if ranges[sub_end - 1].end <= p_end {
                r_idx = sub_end;
            } else {
                r_idx = sub_end - 1;
            }
            p_idx += 1;
        }
        let mut out = Vec::new();
        for sid in candidates {
            let Some(owner) = self.owners.get_mut(&sid) else {
                continue;
            };
            if owner.direct_registrations == 0 || !owner.pool.is_live() {
                continue;
            }
            let Some(surface) = owner.surface.upgrade() else {
                continue;
            };
            let regions = owner.direct_regions.clone();
            for region in regions {
                let geoms = owner.alias_geometry(pools, region)?;
                for geom in geoms {
                    if ranges.iter().any(|r| {
                        geom.ranges
                            .iter()
                            .any(|gr| gr.start < r.end && r.start < gr.end)
                    }) {
                        out.push(aliases::Image {
                            surface: surface.clone(),
                            geometry: geom.clone(),
                        });
                    }
                }
            }
        }
        Ok(out)
    }

    fn direct_images_for_surface(
        &mut self,
        pools: &Index,
        surface_id: u64,
    ) -> Result<Vec<aliases::Image>, BootFault> {
        let Some(owner) = self.owners.get_mut(&surface_id) else {
            return Ok(Vec::new());
        };
        if owner.direct_registrations == 0 || !owner.pool.is_live() {
            return Ok(Vec::new());
        }
        let Some(surface) = owner.surface.upgrade() else {
            return Ok(Vec::new());
        };
        let regions = owner.direct_regions.clone();
        let mut out = Vec::new();
        for region in regions {
            let geoms = owner.alias_geometry(pools, region)?;
            for geom in geoms {
                out.push(aliases::Image {
                    surface: surface.clone(),
                    geometry: geom.clone(),
                });
            }
        }
        Ok(out)
    }

    pub(super) fn collect_writer_pools(
        &self,
        program: &nvn::Program,
        writer_pools: &mut Vec<u64>,
    ) -> Result<(), BootFault> {
        for surface in program.texture_surfaces() {
            let id = surface.identity();
            let Some(owner) = self.owners.get(&id) else {
                continue;
            };
            if !owner.pool.is_live() {
                return Err(fault(("retired NVN image allocation", id)));
            }
            writer_pools.push(owner.pool.serial);
        }
        Ok(())
    }

    pub fn append_writes(
        &mut self,
        pools: &Index,
        program: &nvn::Program,
        targets: &mut BTreeMap<u64, Vec<ImagePage>>,
        raw: &mut Vec<super::coherency::CpuSpan>,
    ) -> Result<MappingProof, BootFault> {
        let mut mappings = Vec::new();
        for access in program.texture_writes() {
            let id = access.surface.identity();
            let Some(owner) = self.owners.get_mut(&id) else {
                continue;
            };
            mappings.push(owner.mapping.proof());
            let map_revision = owner.mapping.number();
            let region = access.region;
            // These images publish via the physical alias ledger, not a potentially
            // stale snapshot of the first surface that wrote the page.
            let compressed = (0x79..=0x94).contains(&owner.desc.format);
            if let [shape] = owner.alias_geometry(pools, region)?
                && shape.region.is_ok()
                && !compressed
                && let Some((backing, base)) = &shape.cpu
            {
                raw.reserve(shape.ranges.len());
                for r in &shape.ranges {
                    let lo = base + (r.start - shape.backing.address());
                    raw.push(super::coherency::CpuSpan {
                        pool: backing.clone(),
                        range: lo..lo + (r.end - r.start),
                    });
                }
                continue;
            }
            let key = RegionKey::new(id, region);
            let geometry = if let Some(ready) = owner
                .geometry
                .get(&key)
                .filter(|g| g.map_revision == map_revision)
            {
                ready.clone()
            } else {
                let ready = Arc::new(owner.prepare(pools, region, map_revision)?);
                owner.geometry.insert(key, ready.clone());
                ready
            };
            if geometry.pages.is_empty() {
                continue;
            }
            let source = Arc::new(ImageRead {
                surface: access.surface.clone(),
                region,
                key,
                bytes: geometry.bytes,
                packing: geometry.packing,
            });
            for (page, parts) in &geometry.pages {
                targets.entry(*page).or_default().push(ImagePage {
                    read: source.clone(),
                    parts: parts.clone(),
                });
            }
        }
        Ok(MappingProof::join(mappings))
    }
}

impl Owner {
    fn prepare(
        &self,
        pools: &Index,
        region: nvn::TextureRegion,
        map_revision: u64,
    ) -> Result<Geometry, BootFault> {
        let mut aliases = Vec::new();
        pools.cpu_aliases(
            self.storage,
            self.storage + self.layout.size,
            |_, a, b, cpu| {
                aliases.push((a - self.storage..b - self.storage, cpu));
            },
        );
        if aliases.is_empty() {
            return Ok(Geometry {
                map_revision,
                bytes: 0,
                pages: Vec::new(),
                packing: Packing::DIRECT,
            });
        }
        if self.desc.samples > 1 {
            return Err(unsupported(
                "GPU-produced CPU-visible NVN texture",
                "multisample publication",
            ));
        }
        let packing = Packing::new_image(&self.desc, region.aspects)?;
        let (runs, bytes) = native_raw_layout(&self.desc, &self.layout, region)?;
        let mut pages: BTreeMap<u64, Vec<ImagePart>> = BTreeMap::new();
        let mut first = 0;
        for run in runs {
            let end = run.storage + run.bytes as u64;
            while aliases
                .get(first)
                .is_some_and(|(alias, _)| alias.end <= run.storage)
            {
                first += 1;
            }
            for (alias, cpu) in aliases[first..]
                .iter()
                .take_while(|(alias, _)| alias.start < end)
            {
                let start = run.storage.max(alias.start);
                let last = end.min(alias.end);
                let mut cpu = cpu + start - alias.start;
                let cpu_end = cpu + last - start;
                let mut packed = run.packed + (start - run.storage) as usize;
                while cpu < cpu_end {
                    let page = cpu & !(PAGE_SIZE - 1);
                    let stop = cpu_end.min(page + PAGE_SIZE);
                    let parts = pages.entry(page).or_default();
                    packing.owned(packed..packed + (stop - cpu) as usize, |owned| {
                        let at = cpu + (owned.start - packed) as u64;
                        let end = at + owned.len() as u64;
                        if let Some(prev) = parts.last_mut()
                            && prev.cpu.end == at
                            && prev.packed + (prev.cpu.end - prev.cpu.start) as usize == owned.start
                        {
                            prev.cpu.end = end;
                        } else {
                            parts.push(ImagePart {
                                cpu: at..end,
                                packed: owned.start,
                            });
                        }
                    });
                    packed += (stop - cpu) as usize;
                    cpu = stop;
                }
            }
        }
        for parts in pages.values_mut() {
            parts.sort_unstable_by_key(|p| p.cpu.start);
            if parts.windows(2).any(|p| p[0].cpu.end > p[1].cpu.start) {
                return Err(unsupported(
                    "GPU-produced CPU-visible NVN texture",
                    "multiple texels alias the same physical bytes",
                ));
            }
        }
        Ok(Geometry {
            map_revision,
            bytes,
            packing,
            pages: pages
                .into_iter()
                .filter_map(|(page, parts)| (!parts.is_empty()).then(|| (page, parts.into())))
                .collect(),
        })
    }
}
