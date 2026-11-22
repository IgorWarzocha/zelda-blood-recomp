//! Resolve each bound material's immutable regions once per live mapping.
//! Only geometry is reusable; ordered alias authority is decided at submission.
use super::*;
use selection::Bound;

pub(in crate::graphics::guest_memory) struct AliasGeometryPlan {
    pub points: Vec<AliasPoint>,
    pub mapped: bool,
    pub missing: bool,
}

impl Registry {
    pub(in crate::graphics::guest_memory) fn alias_points(
        &self,
        pools: &Pools,
        program: &nvn::Program,
    ) -> Result<AliasGeometryPlan, BootFault> {
        let mut rows = Vec::new();
        let mut virtual_owner = false;
        let mut missing = false;
        let mut entries = self.0.lock().map_err(fault)?;
        for (source_point, point) in program.access_points().iter().enumerate() {
            let mut writers_complete = true;
            let images = if let Some(effects) = &point.images {
                let product = entries.effect_rows(pools, effects, false)?;
                writers_complete &= !product.missing_writer;
                virtual_owner |= product.mapped;
                missing |= product.missing;
                product.effect.segments.clone()
            } else {
                Arc::default()
            };
            let mut materials = Vec::new();
            for dir in point
                .materials
                .iter()
                .filter(|dir| dir.texture_accesses().len() != 0 || dir.ordered_count() != 0)
            {
                let product = entries.material(pools, dir)?;
                virtual_owner |= product.mapped;
                missing |= product.missing;
                writers_complete &= !product.missing_writer;
                if product.accesses.is_some() || dir.ordered_count() != 0 {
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
                        rows: product.accesses,
                        qualifier,
                    });
                }
            }
            if !point.physical.is_empty() || !images.is_empty() || !materials.is_empty() {
                let mut derived = AliasPoint {
                    index: point.index,
                    source_point,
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
                    // Prove a superset, independent of current registration.
                    // The ordered cut still consumes only live guest bytes.
                    derived.writers =
                        replicas::check_writers(point.physical.iter(), derived.operands(None)).ok();
                }
                rows.push(derived);
            }
        }
        Ok(AliasGeometryPlan {
            points: rows,
            mapped: virtual_owner,
            missing,
        })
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
