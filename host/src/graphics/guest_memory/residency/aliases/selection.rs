//! Resolve a stage's reachable image reads at this operation's byte cut.
//! Keep guest loads and ordinals unchanged while linking the reachable views.
use super::*;
use crate::graphics::guest_memory::raw_words::WordLoan;
use std::collections::HashSet;
use std::sync::OnceLock;
mod materials {
    //! Link the original operation-local material choices once, preserving exact
    //! image rows and sparse selection whether preparation is required or optional.
    use super::*;

    impl AliasPoint {
        pub(in crate::graphics::guest_memory::residency::aliases) fn link(
            &self,
            selected: Vec<Option<Vec<usize>>>,
            device: &mut nvn::Device,
            images: &mut LinkImages<'_>,
        ) -> Result<Prepared, BootFault> {
            self.link_with(selected, images, |material, selected| {
                material.resolve(device, selected).map(Some).map_err(fault)
            })?
            .ok_or_else(|| fault("required ordered material is unavailable"))
        }

        /// A cold selected row is realized at this ordered point, the same work
        /// an unconditional body performs. A realization error stays with the
        /// original CPU condition and fault owner, never with the gated body.
        pub(in crate::graphics::guest_memory::residency::aliases) fn link_ready(
            &self,
            selected: Vec<Option<Vec<usize>>>,
            device: &mut nvn::Device,
            images: &mut LinkImages<'_>,
        ) -> Result<Result<Prepared, &'static str>, BootFault> {
            let mut unavailable = "selected-material-cold";
            let result = self.link_with(selected, images, |material, selected| {
                if let Some(binding) = material.resolve_ready(selected).map_err(fault)? {
                    return Ok(Some(binding));
                }
                if selected.is_none() {
                    unavailable = "selected-input-unavailable";
                    return Ok(None);
                }
                Ok(material.resolve(device, selected).ok())
            })?;
            Ok(result.ok_or(unavailable))
        }

        fn link_with(
            &self,
            selected: Vec<Option<Vec<usize>>>,
            images: &mut LinkImages<'_>,
            mut resolve: impl FnMut(
                &nvn::DescriptorMaterial,
                Option<&[usize]>,
            ) -> Result<Option<nvn::MaterialBinding>, BootFault>,
        ) -> Result<Option<Prepared>, BootFault> {
            if selected.len() != self.materials.len() {
                return Err(fault("ordered material selection changed original groups"));
            }
            let mut bindings = Vec::new();
            let mut groups = Vec::with_capacity(selected.len());
            for (group, selected) in self.materials.iter().zip(selected) {
                if group.material.ordered_count() != 0 {
                    let Some(binding) = resolve(&group.material, selected.as_deref())? else {
                        return Ok(None);
                    };
                    let replacement = images.resolve(binding.material())?;
                    let surfaces = binding.selected_surfaces();
                    groups.push(Operands::Ordered {
                        replacement,
                        surfaces,
                    });
                    bindings.push(binding);
                    continue;
                }
                let surfaces = selected.map(|slots| {
                    let mut ids: Vec<_> = slots
                        .into_iter()
                        .filter_map(|slot| group.material.texture_identity(slot))
                        .collect();
                    ids.sort_unstable();
                    ids.dedup();
                    ids
                });
                groups.push(Operands::Existing(surfaces));
            }
            Ok(Some(Prepared { groups, bindings }))
        }
    }
}
use super::rows::{Effect, Group};

pub(super) struct Bound {
    pub material: nvn::DescriptorMaterial,
    pub effects: Arc<[Arc<Effect>]>,
    pub qualifier: Option<Arc<dyn nvn::TextureQualifier>>,
}

pub(in crate::graphics::guest_memory) struct AliasPoint {
    pub(super) index: usize,
    pub(super) source_point: usize,
    pub(super) raw_writers: OnceLock<RawWriters>,
    pub(super) selection: bool,
    pub(super) images: Option<Arc<Effect>>,
    pub(super) materials: Vec<Bound>,
    pub(super) writers: Option<replicas::WriterProof>,
    pub(super) selector_writers: OnceLock<ImageWriters>,
}

pub(in crate::graphics::guest_memory) struct LinkImages<'a> {
    registry: &'a Registry,
    pools: &'a Pools,
    effects: HashMap<usize, Arc<[Arc<Effect>]>>,
}

impl<'a> LinkImages<'a> {
    pub(in crate::graphics::guest_memory) fn new(registry: &'a Registry, pools: &'a Pools) -> Self {
        Self {
            registry,
            pools,
            effects: HashMap::new(),
        }
    }

    fn resolve(
        &mut self,
        material: &nvn::DescriptorMaterial,
    ) -> Result<Arc<[Arc<Effect>]>, BootFault> {
        use std::collections::hash_map::Entry;
        match self.effects.entry(material.identity()) {
            Entry::Occupied(rows) => Ok(rows.get().clone()),
            Entry::Vacant(slot) => {
                let mut entries = self.registry.0.lock().map_err(fault)?;
                let product = entries.material(self.pools.geometry(), material)?;
                Ok(slot.insert(product.effects).clone())
            }
        }
    }
}

pub(super) struct Prepared {
    groups: Vec<Operands>,
    pub bindings: Vec<nvn::MaterialBinding>,
}

enum Operands {
    Ordered {
        replacement: Arc<[Arc<Effect>]>,
        // Predicate admission moves the native bindings into LaunchMaterials
        // before applying the selected alias effects.
        surfaces: Option<Arc<[u64]>>,
    },
    Existing(Option<Vec<u64>>),
}

impl AliasPoint {
    pub(in crate::graphics::guest_memory) fn touches(&self, surfaces: &HashSet<u64>) -> bool {
        self.images.iter().any(|effect| effect.touches(surfaces))
            || self
                .materials
                .iter()
                .flat_map(|m| m.effects.iter())
                .any(|effect| effect.touches(surfaces))
    }

    fn image_writers(&self) -> &ImageWriters {
        self.selector_writers
            .get_or_init(|| ImageWriters::new(self.groups(None).flat_map(Group::writes)))
    }

    pub(super) fn selected(
        &self,
        blocked: impl Fn(u64) -> bool,
        mut read: impl FnMut(nvn::TextureInput) -> Option<u32>,
    ) -> Option<Vec<Option<Vec<usize>>>> {
        if !self.selection {
            return None;
        }
        Some(
            self.materials
                .iter()
                .map(|group| {
                    group.qualifier.as_ref().and_then(|qualifier| {
                        // A second invocation of this command could write the selector
                        // before the first invocation reads it. A pre-op value is not a
                        // proof in that case, even if the raw producer is known.
                        qualifier.select(&mut |input| {
                            if blocked(input.physical) {
                                None
                            } else {
                                read(input)
                            }
                        })
                    })
                })
                .collect(),
        )
    }

    pub(super) fn material_groups<'a>(
        &'a self,
        prepared: Option<&'a Prepared>,
    ) -> impl Iterator<Item = Group<'a>> + Clone {
        self.materials
            .iter()
            .enumerate()
            .flat_map(move |(index, group)| {
                let (effects, surfaces) = match prepared.map(|p| &p.groups[index]) {
                    Some(Operands::Ordered {
                        replacement,
                        surfaces,
                    }) => (replacement, surfaces.as_deref()),
                    Some(Operands::Existing(surfaces)) => (&group.effects, surfaces.as_deref()),
                    None => (&group.effects, None),
                };
                rows::selected(effects, surfaces)
            })
    }

    pub(super) fn groups<'p>(
        &'p self,
        selected: Option<&'p Prepared>,
    ) -> impl Iterator<Item = Group<'p>> + Clone {
        self.material_groups(selected)
            .chain(self.images.iter().map(|effect| Group::new(effect)))
    }
}

impl Cut<'_> {
    pub(super) fn project_words<'p>(
        &self,
        points: impl Iterator<Item = &'p AliasPoint>,
        loan: &mut WordLoan<'_>,
    ) {
        if !loan.start_projection() {
            return;
        }
        // Candidate dependency chains use the starting plane, not future
        // bytes. Carry only proved source fragments, then evaluate the
        // actual selector again against the ordered plane after each writer.
        let _trace =
            platform::frame_trace::Span::begin("nvn_project_queued_words", format_args!(""));
        for qualifier in points.flat_map(|point| {
            point
                .materials
                .iter()
                .filter_map(|group| group.qualifier.as_ref())
        }) {
            if loan.projection_exhausted() {
                break;
            }
            qualifier.project(&mut |input| {
                self.accepted
                    .words
                    .read_checked(&self.state.pending.words, loan, input.physical)
                    .ok()
                    .map(|(word, _)| word)
            });
        }
        loan.finish_projection();
    }

    pub(super) fn select(
        &self,
        point: &AliasPoint,
        physical: &nvn::PhysicalAccesses,
        loan: &mut WordLoan<'_>,
    ) -> Option<Vec<Option<Vec<usize>>>> {
        self.select_blocked(point, loan, |at| {
            point
                .raw_writers
                .get_or_init(|| RawWriters::new(physical.potential_writers()))
                .blocks(at)
                || point.image_writers().blocks(at)
        })
    }

    pub(super) fn select_blocked(
        &self,
        point: &AliasPoint,
        loan: &mut WordLoan<'_>,
        blocked: impl Fn(u64) -> bool,
    ) -> Option<Vec<Option<Vec<usize>>>> {
        point.selected(blocked, |input| {
            self.accepted
                .words
                .read_checked(&self.state.pending.words, loan, input.physical)
                .ok()
                .map(|(word, _)| word)
        })
    }
}
