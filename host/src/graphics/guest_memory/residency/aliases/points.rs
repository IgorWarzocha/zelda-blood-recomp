//! Resolve each bound material's immutable regions once per live mapping.
//! Only geometry is reusable; ordered alias authority is decided at submission.
use super::*;
use selection::Bound;
use std::{ops::Deref, sync::OnceLock};

#[derive(Default)]
pub(in crate::graphics::guest_memory) struct AliasPoints {
    points: Vec<AliasPoint>,
    writers: OnceLock<ImageWriters>,
    raw_writers: OnceLock<RawWriters>,
    selectors: bool,
}

impl Deref for AliasPoints {
    type Target = [AliasPoint];
    fn deref(&self) -> &Self::Target {
        &self.points
    }
}

impl AliasPoints {
    pub(in crate::graphics::guest_memory) fn has_word_selectors(&self) -> bool {
        self.selectors
    }

    pub(super) fn raw_writers(&self, program: &nvn::Program) -> &RawWriters {
        self.raw_writers.get_or_init(|| {
            RawWriters::new(
                program
                    .access_points()
                    .iter()
                    .flat_map(|point| point.physical.iter()),
            )
        })
    }

    pub(super) fn image_writers(&self) -> &ImageWriters {
        self.writers.get_or_init(|| {
            ImageWriters::new(
                self.points
                    .iter()
                    .flat_map(|point| point.groups(None).flat_map(rows::Group::writes)),
            )
        })
    }
}

pub(in crate::graphics::guest_memory) struct AliasGeometryPlan {
    pub points: AliasPoints,
    pub missing: bool,
    pub mapping: MappingProof,
}

impl Registry {
    pub(in crate::graphics::guest_memory) fn alias_points(
        &self,
        pools: &Pools,
        program: &nvn::Program,
    ) -> Result<AliasGeometryPlan, BootFault> {
        let mut rows = Vec::new();
        let mut mappings = Vec::new();
        let mut missing = false;
        let mut selectors = false;
        let mut entries = self.0.lock().map_err(fault)?;
        for (source_point, point) in program.access_points().iter().enumerate() {
            let mut writers_complete = true;
            let images = if let Some(effects) = &point.images {
                let product = entries.effect_rows(pools, effects, false)?;
                mappings.push(product.mapping);
                writers_complete &= !product.missing_writer;
                missing |= product.missing;
                Some(product.effect)
            } else {
                None
            };
            let mut materials = Vec::new();
            for dir in point
                .materials
                .iter()
                .flatten()
                .filter(|dir| dir.texture_accesses().len() != 0 || dir.ordered_count() != 0)
            {
                let mut effects = Vec::new();
                for source in dir.texture_effects() {
                    let product = entries.effect_rows(pools, source, dir.ordered_count() != 0)?;
                    mappings.push(product.mapping);
                    missing |= product.missing;
                    writers_complete &= !product.missing_writer;
                    if product.effect.len() != 0 {
                        effects.push(product.effect);
                    }
                }
                if !effects.is_empty() || dir.ordered_count() != 0 {
                    let qualifier = point
                        .qualifiers
                        .iter()
                        .find(|q| q.material() == dir.identity())
                        .filter(|_| {
                            point
                                .materials
                                .iter()
                                .flatten()
                                .filter(|m| m.identity() == dir.identity())
                                .count()
                                == 1
                        })
                        .cloned();
                    materials.push(Bound {
                        material: dir.clone(),
                        effects: rows::material(effects),
                        qualifier,
                    });
                }
            }
            if !point.physical.is_empty() || images.is_some() || !materials.is_empty() {
                let word_selectors = materials.iter().any(|group| group.qualifier.is_some());
                let selection = word_selectors
                    || materials
                        .iter()
                        .any(|group| group.material.ordered_count() != 0);
                selectors |= word_selectors;
                let mut derived = AliasPoint {
                    index: point.index,
                    source_point,
                    raw_writers: OnceLock::new(),
                    selection,
                    images,
                    materials,
                    writers: None,
                    selector_writers: OnceLock::new(),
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
            points: AliasPoints {
                points: rows,
                writers: OnceLock::new(),
                raw_writers: OnceLock::new(),
                selectors,
            },
            mapping: MappingProof::join(mappings),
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
            .is_some_and(|(mapped, _)| mapped))
    }

    pub(super) fn collect_existing(
        &mut self,
        pools: &Pools,
        texture: &nvn::TextureAccess,
        images: &mut Vec<Access>,
    ) -> Result<Option<(bool, MappingProof)>, BootFault> {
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
        Ok(Some((virtual_owner, owner.mapping.proof())))
    }
}
