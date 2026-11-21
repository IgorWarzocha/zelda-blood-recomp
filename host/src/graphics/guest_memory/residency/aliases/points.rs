//! Resolve each bound material's immutable regions once per live mapping.
//! Only geometry is reusable; ordered alias authority is decided at submission.
use super::*;
use selection::{Bound, Rows};

struct Resolved {
    source: Weak<dyn Send + Sync>,
    accesses: Option<Arc<Rows>>,
    map: Option<u64>,
    missing_at: Option<u64>,
}

#[derive(Default)]
pub(in crate::graphics::guest_memory::residency) struct MaterialPlans {
    entries: HashMap<usize, Resolved>,
    installed: u64,
    lent: u64,
    saved_rows: u64,
    requests: u64,
    built_rows: u64,
}

impl Entries {
    pub(super) fn material(
        &mut self,
        pools: &Pools,
        source: &nvn::DescriptorMaterial,
    ) -> Result<(Option<Arc<Rows>>, bool), BootFault> {
        self.materials.requests += 1;
        if self.materials.requests % 128 == 0 {
            // Linked materials can survive many issue cuts. Their immutable
            // geometry must survive with them, even when a cut has retired.
            // The weak source keeps pointer identity unique without pinning
            // the material itself or its expired descriptor alternatives.
            self.materials
                .entries
                .retain(|_, known| known.source.strong_count() != 0);
        }
        let id = source.identity();
        if let Some(known) = self.materials.entries.get(&id)
            && known
                .map
                .is_none_or(|r| r == pools.descriptor_map_revision())
            && known.missing_at.is_none_or(|n| n == self.installs)
        {
            let rows = known.accesses.clone();
            self.materials.lent += 1;
            self.materials.saved_rows += rows.as_ref().map_or(0, |r| r.len() as u64);
            if self.materials.lent.is_power_of_two() {
                eprintln!(
                    "nvn: material alias plans lent={} prepared={} geometry_rows_reused={} geometry_rows_built={} retained_materials={}",
                    self.materials.lent,
                    self.materials.installed,
                    self.materials.saved_rows,
                    self.materials.built_rows,
                    self.materials.entries.len()
                );
            }
            return Ok((rows, known.map.is_some()));
        }
        let mut rows = Vec::new();
        let mut mapped = false;
        let mut missing = false;
        // Ordered read rows come from the linked material, not the directory.
        // Before selection only the already-realized writers can conflict.
        let ordered = source.ordered_count() != 0;
        let reads = source
            .texture_accesses()
            .iter()
            .take(if ordered { 0 } else { usize::MAX });
        let writers = source
            .texture_writes()
            .take(if ordered { usize::MAX } else { 0 });
        for access in reads.chain(writers) {
            match self.collect_existing(pools, access, &mut rows)? {
                Some(virtual_owner) => mapped |= virtual_owner,
                None => missing = true,
            }
        }
        let rows = (!rows.is_empty()).then(|| Arc::new(Rows::new(rows)));
        self.materials.installed += 1;
        self.materials.built_rows += rows.as_ref().map_or(0, |r| r.len() as u64);
        self.materials.entries.insert(
            id,
            Resolved {
                source: source.lifetime_key().1,
                accesses: rows.clone(),
                map: mapped.then(|| pools.descriptor_map_revision()),
                missing_at: missing.then_some(self.installs),
            },
        );
        Ok((rows, mapped))
    }
}

impl Registry {
    pub(in crate::graphics::guest_memory) fn alias_points(
        &self,
        pools: &Pools,
        program: &nvn::Program,
    ) -> Result<(Vec<AliasPoint>, bool), BootFault> {
        let mut rows = Vec::new();
        let mut virtual_owner = false;
        let mut entries = self.0.lock().map_err(fault)?;
        for point in program.access_points() {
            let mut writers_complete = true;
            let raw: Vec<_> = point
                .physical
                .iter()
                .copied()
                .filter(|access| pools.guest_physical(access.address..access.address + access.size))
                .collect();
            let mut images = Vec::new();
            for texture in point.images.iter() {
                writers_complete &=
                    !texture.write || entries.owners.contains_key(&texture.surface.identity());
                virtual_owner |= entries.collect_use(pools, texture, &mut images)?;
            }
            let mut materials = Vec::new();
            for dir in point
                .materials
                .iter()
                .filter(|dir| !dir.texture_accesses().is_empty() || dir.ordered_count() != 0)
            {
                writers_complete &= dir
                    .texture_writes()
                    .all(|w| entries.owners.contains_key(&w.surface.identity()));
                let (rows, mapped) = entries.material(pools, dir)?;
                virtual_owner |= mapped;
                if rows.is_some() || dir.ordered_count() != 0 {
                    let qualifier = point
                        .qualifiers
                        .iter()
                        .find(|q| q.material() == dir.identity())
                        .filter(|_| {
                            point
                                .materials
                                .iter()
                                .filter(|m| m.identity() == dir.identity())
                                .count()
                                == 1
                        })
                        .cloned();
                    materials.push(Bound {
                        material: dir.clone(),
                        rows,
                        qualifier,
                    });
                }
            }
            if !raw.is_empty() || !images.is_empty() || !materials.is_empty() {
                let mut point = AliasPoint {
                    index: point.index,
                    raw,
                    images,
                    materials,
                    writers: None,
                };
                // Concrete writers are already retained in material rows.
                // Ordered/deferred linking can add only read-only sampled
                // views, and rejects an ordered writable descriptor. Prove
                // the full writer set once, before any optional selection.
                // A failed full proof is not a fault until the actual subset
                // reaches issue; keep that existing operation-time check.
                if writers_complete {
                    point.writers = replicas::check_writers(&point.raw, point.operands(None)).ok();
                }
                rows.push(point);
            }
        }
        Ok((rows, virtual_owner))
    }
}

impl Entries {
    pub(super) fn collect_use(
        &mut self,
        pools: &Pools,
        texture: &nvn::TextureAccess,
        images: &mut Vec<Access>,
    ) -> Result<bool, BootFault> {
        Ok(self
            .collect_existing(pools, texture, images)?
            .unwrap_or(false))
    }

    fn collect_existing(
        &mut self,
        pools: &Pools,
        texture: &nvn::TextureAccess,
        images: &mut Vec<Access>,
    ) -> Result<Option<bool>, BootFault> {
        let Some(owner) = self.owners.get_mut(&texture.surface.identity()) else {
            return Ok(None);
        };
        let virtual_owner = owner.pool.is_virtual();
        for geometry in owner.alias_geometry(pools, texture.region)? {
            images.push(Access {
                image: Image {
                    surface: texture.surface.clone(),
                    geometry: geometry.clone(),
                },
                read: texture.read || (texture.write && !texture.overwrite),
                write: texture.write,
            });
        }
        Ok(Some(virtual_owner))
    }
}
