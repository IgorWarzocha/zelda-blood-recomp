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
    AliasBatch, AliasPoint, AliasPoints, AliasPrefix, Aliases, Choices, LinkImages, LinkImagesCache,
};
pub(in crate::graphics::guest_memory) use aliases::{HostReleases, HostVisible};
pub(super) use packing::Packing;
pub(in crate::graphics) use storage_identity::SceneImageKey;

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

#[derive(Default)]
pub(super) struct Entries {
    materials: aliases::MaterialPlans,
    pub(super) owners: platform::fast_hash::FastHashMap<u64, Owner>,
    owner_index: owners::Index,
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
            },
        );
        set.recent_installs.record(set.installs, id);
        set.published_epoch.store(set.installs, Ordering::Release);
        Ok(())
    }
}

impl Entries {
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
