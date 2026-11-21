//! Resolve a stage's reachable image reads at this operation's byte cut.
//! Keep guest loads and ordinals unchanged while linking the reachable views.
use super::*;
use crate::graphics::guest_memory::raw_words::{WordLoan, WordMiss};

pub(super) struct Rows {
    all: Box<[Access]>,
    writers: Box<[usize]>,
}

impl Rows {
    pub(super) fn new(mut all: Vec<Access>) -> Self {
        all.sort_unstable_by_key(|a| a.image.surface.identity());
        let writers = all
            .iter()
            .enumerate()
            .filter_map(|(i, a)| a.write.then_some(i))
            .collect();
        Self {
            all: all.into_boxed_slice(),
            writers,
        }
    }

    pub(super) fn len(&self) -> usize {
        self.all.len()
    }

    fn surface(&self, id: u64) -> &[Access] {
        let first = self
            .all
            .partition_point(|a| a.image.surface.identity() < id);
        let tail = &self.all[first..];
        &tail[..tail.partition_point(|a| a.image.surface.identity() == id)]
    }
}

pub(super) struct Bound {
    pub material: nvn::DescriptorMaterial,
    pub rows: Option<Arc<Rows>>,
    pub qualifier: Option<Arc<dyn nvn::TextureQualifier>>,
}

pub(in crate::graphics::guest_memory) struct AliasPoint {
    pub(super) index: usize,
    pub(super) raw: Vec<nvn::PhysicalAccess>,
    pub(super) images: Vec<Access>,
    pub(super) materials: Vec<Bound>,
    pub(super) writers: Option<replicas::WriterProof>,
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
                let (rows, _) = self
                    .registry
                    .0
                    .lock()
                    .map_err(fault)?
                    .material(self.pools, material)?;
                Ok(slot.insert(rows).clone())
            }
        }
    }
}

pub(super) struct Prepared {
    groups: Vec<Operands>,
    pub bindings: Vec<nvn::MaterialBinding>,
}

struct Operands {
    replacement: Option<Arc<Rows>>,
    late: bool,
    surfaces: Option<Vec<u64>>,
}

impl AliasPoint {
    fn writable_word(&self, at: u64) -> bool {
        let Some(end) = at.checked_add(4) else {
            return true;
        };
        let span = at..end;
        self.raw
            .iter()
            .any(|r| r.write && overlap(&(r.address..r.address + r.size), &span))
            || self
                .images
                .iter()
                .filter(|a| a.write)
                .chain(
                    self.materials
                        .iter()
                        .filter_map(|m| m.rows.as_ref())
                        .flat_map(|rows| rows.writers.iter().map(|&i| &rows.all[i])),
                )
                .any(|a| replicas::intersects(&a.image, &span))
    }

    pub(super) fn selected(
        &self,
        mut read: impl FnMut(nvn::TextureInput, &[u8; 32], &mut Stats) -> Option<u32>,
        stats: &mut Stats,
    ) -> Option<Vec<Option<Vec<usize>>>> {
        if self
            .materials
            .iter()
            .all(|m| m.qualifier.is_none() && m.material.ordered_count() == 0)
        {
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
                            if self.writable_word(input.physical) {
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

    pub(super) fn link(
        &self,
        selected: Vec<Option<Vec<usize>>>,
        device: &mut nvn::Device,
        images: &mut LinkImages<'_>,
        stats: &mut Stats,
    ) -> Result<Prepared, BootFault> {
        let mut bindings = Vec::new();
        let mut groups = Vec::with_capacity(selected.len());
        for (group, selected) in self.materials.iter().zip(selected) {
            let ordered = group.material.ordered_count();
            let late = ordered != 0;
            let mut replacement = None;
            let material = if late {
                let binding = group
                    .material
                    .resolve(device, selected.as_deref())
                    .map_err(fault)?;
                replacement = images.resolve(binding.material())?;
                stats.ordered += ordered;
                stats.deferred += group.material.deferred_count();
                stats.omitted +=
                    group.material.descriptor_count() - binding.material().descriptor_count();
                stats.omitted_deferred += binding.omitted_deferred();
                stats.reused_materials += usize::from(binding.reused());
                stats.resolved_materials += 1;
                stats.full_materials += usize::from(selected.is_none());
                bindings.push(binding);
                bindings.last().unwrap().material()
            } else {
                &group.material
            };
            let surfaces = selected.map(|slots| {
                let mut ids: Vec<_> = slots
                    .into_iter()
                    .filter_map(|slot| material.texture_identity(slot))
                    .collect();
                ids.sort_unstable();
                ids.dedup();
                stats.selected += ids.len();
                ids
            });
            groups.push(Operands {
                replacement,
                late,
                surfaces,
            });
        }
        Ok(Prepared { groups, bindings })
    }

    pub(super) fn slices<'a>(&'a self, prepared: &'a Prepared) -> Vec<&'a [Access]> {
        let mut slices = Vec::new();
        for (group, choice) in self.materials.iter().zip(&prepared.groups) {
            let rows = if choice.late {
                &choice.replacement
            } else {
                &group.rows
            };
            let Some(rows) = rows else {
                continue;
            };
            if let Some(ids) = &choice.surfaces {
                slices.extend(
                    ids.iter()
                        .map(|&id| rows.surface(id))
                        .filter(|r| !r.is_empty()),
                );
            } else {
                slices.push(rows.all.as_ref());
            }
        }
        slices
    }

    pub(super) fn operands<'p>(
        &'p self,
        selected: Option<&'p [&'p [Access]]>,
    ) -> impl Iterator<Item = &'p Access> + Clone {
        let full = if selected.is_none() {
            self.materials.as_slice()
        } else {
            &[]
        };
        full.iter()
            .filter_map(|m| m.rows.as_ref())
            .flat_map(|rows| rows.all.iter())
            .chain(selected.unwrap_or_default().iter().flat_map(|r| r.iter()))
            .chain(&self.images)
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
                    .read_checked(&self.pending.words, loan, input.physical)
                    .ok()
                    .map(|(word, _)| word)
            });
        }
        loan.finish_projection(audit);
    }

    pub(super) fn select(
        &self,
        point: &AliasPoint,
        loan: &mut WordLoan<'_>,
        stats: &mut Stats,
        audit: bool,
    ) -> Option<Vec<Option<Vec<usize>>>> {
        point.selected(
            |input, source, stats| {
                let at = input.physical;
                let proof = match self
                    .accepted
                    .words
                    .read_checked(&self.pending.words, loan, at)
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
                    let pending = self.pending.current.at(at);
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
