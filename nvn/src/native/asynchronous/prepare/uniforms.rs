//! Select original binding versions at their actual immutable shader consumers.
use crate::native::replay::Range;
use shader::native as n;
mod statistics;
const ALL: u32 = (1 << 18) - 1;

struct Candidate {
    range: Range,
    required: bool,
}

pub(super) struct Uniforms {
    current: [[usize; 18]; 8],
    unrequired: [u32; 8],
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
                    required: false,
                });
                index
            })
        });
        Self {
            current,
            unrequired: [ALL; 8],
            candidates,
            statistics: Default::default(),
        }
    }

    pub(super) fn bind(&mut self, stage: usize, slot: usize, range: Range) {
        self.current[stage][slot] = self.candidates.len();
        self.unrequired[stage] |= 1 << slot;
        self.candidates.push(Candidate {
            range,
            required: false,
        });
    }

    pub(super) fn require(&mut self, stage: usize, analysis: Option<&n::Analysis>) {
        self.statistics.consumers += 1;
        let mut mask = 0u32;
        if let Some(analysis) = analysis {
            // This is the same immutable list copied into Artifact.interface
            // and consumed by prepare_native_shader_admitted. Indexed/flat
            // reads and constant image handles already contribute to it.
            for constant in &analysis.constants {
                match constant.bank {
                    3..=16 => mask |= 1 << (constant.bank - 3),
                    17 if stage == 2 => mask |= 1 << 14,
                    // Other banks have source/driver/root owners, not UBOs.
                    _ => (),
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
        // Demand is monotonic for one binding version. A rebind alone resets
        // its bit, so repeated consumers do not revisit selected entries.
        mask &= self.unrequired[stage];
        self.unrequired[stage] &= !mask;
        while mask != 0 {
            let slot = mask.trailing_zeros() as usize;
            self.candidates[self.current[stage][slot]].required = true;
            mask &= mask - 1;
        }
    }

    pub(super) fn into_ranges(mut self) -> Vec<Range> {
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
            if candidate.required {
                self.statistics.selected += 1;
                self.statistics.selected_bytes =
                    self.statistics.selected_bytes.saturating_add(bytes);
                ranges.push(range);
            }
        }
        self.statistics.record();
        ranges
    }
}
