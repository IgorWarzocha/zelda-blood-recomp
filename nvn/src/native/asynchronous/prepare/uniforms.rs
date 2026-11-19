//! Select original binding versions at their actual immutable shader consumers.
use crate::native::constant_window::{self, Capture};
use crate::native::replay::Range;
use shader::native as n;
mod statistics;
const ALL: u32 = (1 << 18) - 1;

struct Candidate {
    range: Range,
    bytes: u64,
}

pub(super) struct Uniforms {
    current: [[usize; 18]; 8],
    incomplete: [u32; 8],
    candidates: Vec<Candidate>,
    statistics: statistics::Counts,
}

impl Uniforms {
    pub(super) fn new(bindings: &[[Range; 18]; 8]) -> Self {
        let mut candidates = Vec::with_capacity(8 * 18);
        let current = std::array::from_fn(|stage| {
            std::array::from_fn(|slot| {
                let index = candidates.len();
                candidates.push(Candidate {
                    range: bindings[stage][slot],
                    bytes: 0,
                });
                index
            })
        });
        Self {
            current,
            incomplete: [ALL; 8],
            candidates,
            statistics: Default::default(),
        }
    }

    pub(super) fn bind(&mut self, stage: usize, slot: usize, range: Range) {
        self.current[stage][slot] = self.candidates.len();
        self.incomplete[stage] |= 1 << slot;
        self.candidates.push(Candidate { range, bytes: 0 });
    }

    pub(super) fn require(&mut self, stage: usize, analysis: Option<&n::Analysis>) {
        self.statistics.consumers += 1;
        let mut mask = 0u32;
        if let Some(analysis) = analysis {
            // This is the same immutable list copied into Artifact.interface
            // and consumed by prepare_native_shader_admitted. Indexed/flat
            // reads and constant image handles already contribute to it.
            for constant in &analysis.constants {
                let slot = match constant.bank {
                    3..=16 => usize::from(constant.bank - 3),
                    17 if stage == 2 => 14,
                    // Other banks have source/driver/root owners, not UBOs.
                    _ => continue,
                };
                if self.incomplete[stage] & (1 << slot) != 0 {
                    let range = self.candidates[self.current[stage][slot]].range;
                    let bytes = constant_window::bytes(constant, range.size);
                    self.require_bytes(stage, slot, bytes);
                }
            }
            if analysis.global_access != 0 {
                // Any live address/extent failure can select the declared
                // global alternatives, even when unresolved_global is zero.
                self.statistics.global_consumers += 1;
                let count = analysis.program.driver.uniform_buffers;
                if count <= 18 {
                    mask |= (1u32 << count) - 1;
                } else {
                    self.statistics.conservative_consumers += 1;
                    mask = ALL;
                }
            }
        } else {
            // Preserve the ordinary later compiler/source failure. An absent
            // proof cannot exclude any binding in this consumed stage.
            self.statistics.conservative_consumers += 1;
            mask = ALL;
        }
        // Full alternatives are monotonic. A shorter static use can still be
        // followed by a larger or indexed consumer of this same binding version.
        mask &= self.incomplete[stage];
        while mask != 0 {
            let slot = mask.trailing_zeros() as usize;
            self.require_bytes(stage, slot, u64::MAX);
            mask &= mask - 1;
        }
    }

    fn require_bytes(&mut self, stage: usize, slot: usize, bytes: u64) {
        let candidate = &mut self.candidates[self.current[stage][slot]];
        let complete = candidate.range.size.min(65536);
        candidate.bytes = candidate.bytes.max(bytes.min(complete));
        if candidate.bytes == complete {
            self.incomplete[stage] &= !(1 << slot);
        }
    }

    pub(super) fn into_ranges(mut self) -> Vec<Capture> {
        let mut ranges = Vec::new();
        // Preserve inherited/bind order, including distinct versions of the
        // same slot. A later rebind cannot replace an earlier consumer's cut.
        for candidate in self.candidates {
            let range = candidate.range;
            if range.address == 0 || range.size == 0 {
                continue;
            }
            self.statistics.candidates += 1;
            let bytes = range.size.min(65536);
            self.statistics.candidate_bytes = self.statistics.candidate_bytes.saturating_add(bytes);
            if candidate.bytes != 0 {
                self.statistics.selected += 1;
                self.statistics.selected_bytes = self
                    .statistics
                    .selected_bytes
                    .saturating_add(candidate.bytes);
                ranges.push(Capture {
                    range,
                    bytes: candidate.bytes,
                });
            }
        }
        self.statistics.record();
        ranges
    }
}
