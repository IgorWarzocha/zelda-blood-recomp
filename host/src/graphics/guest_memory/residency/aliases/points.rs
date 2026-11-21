//! Resolve each bound material's immutable regions once per live mapping.
//! Only geometry is reusable; ordered alias authority is decided at submission.
use super::*;
use selection::Bound;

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
                .filter(|dir| dir.texture_accesses().len() != 0 || dir.ordered_count() != 0)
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

    pub(super) fn collect_existing(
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
