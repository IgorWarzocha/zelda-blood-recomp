//! Resolve a stage's reachable image reads at this operation's byte cut.
//! The Vulkan descriptor set and the executed guest loads are unchanged.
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
    pub rows: Arc<Rows>,
    pub qualifier: Option<Arc<dyn nvn::TextureQualifier>>,
}

pub(in crate::graphics::guest_memory) struct AliasPoint {
    pub(super) index: usize,
    pub(super) raw: Vec<nvn::PhysicalAccess>,
    pub(super) images: Vec<Access>,
    pub(super) materials: Vec<Bound>,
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
                        .flat_map(|m| m.rows.writers.iter().map(|&i| &m.rows.all[i])),
                )
                .any(|a| replicas::intersects(&a.image, &span))
    }

    pub(super) fn selected(
        &self,
        mut read: impl FnMut(nvn::TextureInput, &[u8; 32], &mut Stats) -> Option<u32>,
        stats: &mut Stats,
    ) -> Option<Vec<&[Access]>> {
        if self.materials.iter().all(|m| m.qualifier.is_none()) {
            return None;
        }
        let mut slices = Vec::new();
        for group in &self.materials {
            let mut allowed = None;
            if let Some(qualifier) = &group.qualifier {
                // A second invocation of this command could write the selector
                // before the first invocation reads it. A pre-op value is not a
                // proof in that case, even if the raw producer is known.
                allowed = qualifier.select(&mut |input| {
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
            }
            if let Some(ids) = allowed {
                stats.groups += 1;
                stats.candidates += group.rows.len();
                for id in ids {
                    let rows = group.rows.surface(id);
                    if !rows.is_empty() {
                        stats.selected += rows.len();
                        slices.push(rows);
                    }
                }
            } else {
                slices.push(&group.rows.all);
            }
        }
        Some(slices)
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
            .flat_map(|m| m.rows.all.iter())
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

    pub(super) fn select<'p>(
        &self,
        point: &'p AliasPoint,
        loan: &mut WordLoan<'_>,
        stats: &mut Stats,
        audit: bool,
    ) -> Option<Vec<&'p [Access]>> {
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
