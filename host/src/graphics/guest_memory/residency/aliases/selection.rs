//! Resolve a stage's reachable image reads at this operation's byte cut.
//! Keep guest loads and ordinals unchanged while linking the reachable views.
use super::*;
use crate::graphics::guest_memory::raw_words::{WordLoan, WordMiss};
use std::collections::HashSet;
use std::sync::OnceLock;
mod materials;

use super::rows::{Group, Rows, Segment};

pub(super) struct Bound {
    pub material: nvn::DescriptorMaterial,
    pub rows: Option<Arc<Rows>>,
    pub qualifier: Option<Arc<dyn nvn::TextureQualifier>>,
}

pub(in crate::graphics::guest_memory) struct AliasPoint {
    pub(super) index: usize,
    pub(super) source_point: usize,
    pub(super) raw_writers: OnceLock<RawWriters>,
    pub(super) selection: bool,
    pub(super) images: Arc<[Arc<Segment>]>,
    pub(super) materials: Vec<Bound>,
    pub(super) writers: Option<replicas::WriterProof>,
    pub(super) selector_writers: OnceLock<ImageWriters>,
}

pub(in crate::graphics::guest_memory) struct LinkImages<'a> {
    registry: &'a Registry,
    pools: &'a Pools,
    rows: HashMap<usize, Option<Arc<Rows>>>,
}

impl<'a> LinkImages<'a> {
    pub(in crate::graphics::guest_memory) fn new(registry: &'a Registry, pools: &'a Pools) -> Self {
        Self {
            registry,
            pools,
            rows: HashMap::new(),
        }
    }

    fn resolve(
        &mut self,
        material: &nvn::DescriptorMaterial,
    ) -> Result<Option<Arc<Rows>>, BootFault> {
        use std::collections::hash_map::Entry;
        match self.rows.entry(material.identity()) {
            Entry::Occupied(rows) => Ok(rows.get().clone()),
            Entry::Vacant(slot) => {
                let rows = self
                    .registry
                    .0
                    .lock()
                    .map_err(fault)?
                    .material(self.pools, material)?
                    .accesses;
                Ok(slot.insert(rows).clone())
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
        replacement: Option<Arc<Rows>>,
        // Predicate admission moves the native bindings into LaunchMaterials
        // before applying the selected alias effects.
        surfaces: Option<Arc<[u64]>>,
    },
    Existing(Option<Vec<u64>>),
}

impl AliasPoint {
    pub(in crate::graphics::guest_memory) fn touches(&self, surfaces: &HashSet<u64>) -> bool {
        self.images
            .iter()
            .any(|segment| surfaces.contains(&segment.surface()))
            || self
                .materials
                .iter()
                .filter_map(|m| m.rows.as_ref())
                .any(|rows| rows.touches(surfaces))
    }

    fn image_writers(&self) -> &ImageWriters {
        self.selector_writers
            .get_or_init(|| ImageWriters::new(self.groups(None).flat_map(Group::writes)))
    }

    pub(super) fn selected(
        &self,
        blocked: impl Fn(u64) -> bool,
        mut read: impl FnMut(nvn::TextureInput, &[u8; 32], &mut Stats) -> Option<u32>,
        stats: &mut Stats,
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
                        let allowed = qualifier.select(&mut |input| {
                            if blocked(input.physical) {
                                stats.writer_conflicts += 1;
                                None
                            } else {
                                let word = read(input, qualifier.source(), stats);
                                stats.unavailable += usize::from(word.is_none());
                                word
                            }
                        });
                        stats.fallbacks += usize::from(allowed.is_none());
                        if allowed.is_some() {
                            stats.groups += 1;
                            stats.candidates += group.material.descriptor_count();
                        }
                        allowed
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
                let (rows, surfaces) = match prepared.map(|p| &p.groups[index]) {
                    Some(Operands::Ordered {
                        replacement,
                        surfaces,
                    }) => (replacement, surfaces.as_deref()),
                    Some(Operands::Existing(surfaces)) => (&group.rows, surfaces.as_deref()),
                    None => (&group.rows, None),
                };
                rows.iter().flat_map(move |rows| {
                    surfaces
                        .is_none()
                        .then_some(Group::Material(rows))
                        .into_iter()
                        .chain(surfaces.into_iter().flat_map(move |ids| {
                            ids.iter()
                                .flat_map(move |&id| rows.surface(id))
                                .map(Group::Segment)
                        }))
                })
            })
    }

    pub(super) fn groups<'p>(
        &'p self,
        selected: Option<&'p Prepared>,
    ) -> impl Iterator<Item = Group<'p>> + Clone {
        self.material_groups(selected)
            .chain(self.images.iter().map(Group::Segment))
    }

    pub(super) fn operands<'p>(
        &'p self,
        selected: Option<&'p Prepared>,
    ) -> impl Iterator<Item = &'p Access> + Clone {
        self.groups(selected).flat_map(Group::all)
    }
}

#[derive(Default)]
pub(super) struct Stats {
    pub groups: usize,
    pub candidates: usize,
    pub selected: usize,
    pub fallbacks: usize,
    pub writer_conflicts: usize,
    pub unavailable: usize,
    memo_words: usize,
    small_seed_words: usize,
    projected_words: usize,
    first_miss: Option<FirstMiss>,
    ordered: usize,
    deferred: usize,
    omitted: usize,
    omitted_deferred: usize,
    full_materials: usize,
    reused_materials: usize,
    resolved_materials: usize,
}

struct FirstMiss {
    op: usize,
    input: nvn::TextureInput,
    source: [u8; 32],
    plane: &'static str,
    pending: bool,
    proof: WordMiss,
}

impl std::fmt::Display for FirstMiss {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "op={} physical={:#x} guest={:#x} origin={:?} plane={} plane_pending={} source=",
            self.op,
            self.input.physical,
            self.input.guest,
            self.input.origin,
            self.plane,
            self.pending
        )?;
        for byte in self.source {
            write!(f, "{byte:02x}")?;
        }
        write!(f, " {}", self.proof)
    }
}

impl Cut<'_> {
    pub(super) fn project_words<'p>(
        &self,
        points: impl Iterator<Item = &'p AliasPoint>,
        loan: &mut WordLoan<'_>,
        audit: bool,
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
        loan.finish_projection(audit);
    }

    pub(super) fn select(
        &self,
        point: &AliasPoint,
        raw: impl Iterator<Item = nvn::PhysicalAccess> + Clone,
        loan: &mut WordLoan<'_>,
        stats: &mut Stats,
        audit: bool,
    ) -> Option<Vec<Option<Vec<usize>>>> {
        self.select_blocked(point, loan, stats, audit, |at| {
            point
                .raw_writers
                .get_or_init(|| RawWriters::new(raw.clone()))
                .blocks(at)
                || point.image_writers().blocks(at)
        })
    }

    pub(super) fn select_blocked(
        &self,
        point: &AliasPoint,
        loan: &mut WordLoan<'_>,
        stats: &mut Stats,
        audit: bool,
        blocked: impl Fn(u64) -> bool,
    ) -> Option<Vec<Option<Vec<usize>>>> {
        point.selected(
            blocked,
            |input, source, stats| {
                let at = input.physical;
                let proof =
                    match self
                        .accepted
                        .words
                        .read_checked(&self.state.pending.words, loan, at)
                    {
                        Ok((word, proof)) => {
                            stats.memo_words += usize::from(proof.memo);
                            stats.small_seed_words += usize::from(proof.small_seed);
                            stats.projected_words += usize::from(proof.projected);
                            return Some(word);
                        }
                        Err(proof) => proof,
                    };
                if audit && stats.first_miss.is_none() {
                    let pending = self.state.pending.current.at(at);
                    let owner = match pending.or_else(|| self.accepted.current.at(at)) {
                        None => "unowned",
                        Some(OwnerPlane::Raw) => "raw",
                        Some(OwnerPlane::CpuSeed) => "cpu_seed",
                        Some(OwnerPlane::Image(_)) => "image",
                        Some(OwnerPlane::Mirrored(_)) => "mirror",
                    };
                    stats.first_miss = Some(FirstMiss {
                        op: point.index,
                        input,
                        source: *source,
                        plane: owner,
                        pending: pending.is_some(),
                        proof,
                    });
                }
                None
            },
            stats,
        )
    }
}

impl Stats {
    pub fn emit_encoding(&self, launches: usize, bridges: usize, reused: bool) {
        if launches != 0 {
            platform::frame_trace::event(
                "nvn_ordered_encoding",
                format_args!("launches={launches} bridges={bridges} reused={reused}"),
            );
        }
    }

    pub fn emit_materials(&self) {
        if self.ordered != 0 {
            platform::frame_trace::event(
                "nvn_ordered_material",
                format_args!(
                    "ordered_slots={} deferred_slots={} omitted_slots={} omitted_deferred_slots={} full_materials={} resolved_materials={} reused_materials={}",
                    self.ordered,
                    self.deferred,
                    self.omitted,
                    self.omitted_deferred,
                    self.full_materials,
                    self.resolved_materials,
                    self.reused_materials,
                ),
            );
        }
    }

    pub fn report(&self, program: usize) {
        if self.groups + self.fallbacks != 0 {
            eprintln!(
                "nvn.alias_selection program={program} qualified={} candidates={} selected={} fallbacks={} writable_dependencies={} unavailable_words={} memo_words={} small_seed_words={} projected_words={}",
                self.groups,
                self.candidates,
                self.selected,
                self.fallbacks,
                self.writer_conflicts,
                self.unavailable,
                self.memo_words,
                self.small_seed_words,
                self.projected_words
            );
            if let Some(miss) = &self.first_miss {
                eprintln!("nvn.raw_word_miss program={program} {miss}");
            }
        }
    }
}
