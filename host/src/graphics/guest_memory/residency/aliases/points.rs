//! Resolve each bound material's immutable regions once per live mapping.
//! Only geometry is reusable; ordered alias authority is decided at submission.
use super::*;
use selection::Bound;
use std::{ops::Deref, sync::OnceLock};

#[derive(Default)]
pub(in crate::graphics::guest_memory) struct AliasPoints {
    points: Vec<AliasPoint>,
    writers: OnceLock<ImageWriters>,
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

    pub(super) fn image_writers(&self) -> &ImageWriters {
        self.writers.get_or_init(|| {
            let mut writers = Vec::new();
            for point in &self.points {
                point.visit_groups(None, |group| writers.extend(group.writes()));
            }
            ImageWriters::new(writers.into_iter())
        })
    }
}

pub(in crate::graphics::guest_memory) struct AliasGeometryPlan {
    pub points: AliasPoints,
    pub missing: bool,
    pub missing_surfaces: Box<[u64]>,
    pub mapping: MappingProof,
}

impl Entries {
    pub(in crate::graphics::guest_memory) fn alias_points(
        &mut self,
        pools: GeometryPools<'_>,
        program: &nvn::Program,
    ) -> Result<AliasGeometryPlan, BootFault> {
        let mut rows = Vec::new();
        let mut mappings = Vec::new();
        let mut missing = false;
        let mut missing_surfaces = Vec::new();
        let mut selectors = false;
        for (source_point, point) in program.access_points().iter().enumerate() {
            let mut writers_complete = true;
            let images = if let Some(effects) = point.images() {
                let product = self.effect_rows(pools, effects, false)?;
                mappings.push(product.mapping);
                writers_complete &= !product.missing_writer;
                missing |= product.missing;
                if !product.missing_surfaces.is_empty() {
                    missing_surfaces.extend_from_slice(&product.missing_surfaces);
                }
                Some(product.effect)
            } else {
                None
            };
            let mut materials = Vec::new();
            for dir in point
                .materials()
                .iter()
                .flatten()
                .filter(|dir| dir.texture_accesses().len() != 0 || dir.ordered_count() != 0)
            {
                let product = self.material(pools, dir)?;
                mappings.push(product.mapping);
                missing |= product.missing;
                if !product.missing_surfaces.is_empty() {
                    missing_surfaces.extend_from_slice(&product.missing_surfaces);
                }
                writers_complete &= !product.missing_writer;
                if !product.effects.is_empty() || dir.ordered_count() != 0 {
                    let qualifier = point
                        .qualifiers()
                        .iter()
                        .find(|q| q.material() == dir.identity())
                        .filter(|_| {
                            point
                                .materials()
                                .iter()
                                .flatten()
                                .filter(|m| m.identity() == dir.identity())
                                .count()
                                == 1
                        })
                        .cloned();
                    materials.push(Bound {
                        material: dir.clone(),
                        effects: product.effects,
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
                    let mut writers = Vec::new();
                    derived.visit_groups(None, |group| writers.extend(group.writes()));
                    derived.writers = replicas::WriterProof::admit(
                        point.physical.potential_writers(),
                        writers.into_iter(),
                    );
                }
                rows.push(derived);
            }
        }
        missing_surfaces.sort_unstable();
        missing_surfaces.dedup();
        Ok(AliasGeometryPlan {
            points: AliasPoints {
                points: rows,
                writers: OnceLock::new(),
                selectors,
            },
            mapping: MappingProof::join(mappings),
            missing,
            missing_surfaces: missing_surfaces.into_boxed_slice(),
        })
    }
    pub(super) fn collect_use(
        &mut self,
        pools: &Index,
        texture: &nvn::TextureAccess,
        images: &mut Vec<Access>,
    ) -> Result<bool, BootFault> {
        Ok(self
            .collect_existing(pools, texture.into(), images)?
            .is_some_and(|(mapped, _)| mapped))
    }

    pub(super) fn collect_existing(
        &mut self,
        pools: &Index,
        texture: nvn::TextureAccessRef<'_>,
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
