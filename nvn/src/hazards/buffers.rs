//! Keep every outstanding reader and writer until its overlapping successor.
//! Visibility is remembered per destination stage set, never per whole buffer.
use super::{Ranges, Scope, Use, access::barrier};
use ash::vk;
use std::collections::HashMap;
use vk::{AccessFlags2 as A, PipelineStageFlags2 as P};

#[derive(Default)]
struct Buffer {
    writers: HashMap<Scope, Ranges>,
    readers: HashMap<Scope, Ranges>,
    visible: HashMap<P, Ranges>,
}

impl Buffer {
    fn discard(&mut self, a: u64, b: u64) {
        self.writers.retain(|_, ranges| {
            ranges.remove(a, b);
            !ranges.is_empty()
        });
        self.readers.retain(|_, ranges| {
            ranges.remove(a, b);
            !ranges.is_empty()
        });
        self.visible.retain(|_, ranges| {
            ranges.remove(a, b);
            !ranges.is_empty()
        });
    }
}

#[derive(Default)]
pub(crate) struct Hazards(HashMap<vk::Buffer, Buffer>);

impl Hazards {
    pub(crate) fn dependencies(&self, uses: &[Use]) -> Vec<vk::BufferMemoryBarrier2<'static>> {
        let mut barriers = Vec::new();
        for use_ in uses {
            let Some(prior) = self.0.get(&use_.span.buffer.handle) else {
                continue;
            };
            let (a, b) = (use_.span.offset, use_.span.offset + use_.span.len);
            let mut source = Scope::default();
            let mut conflicts = Ranges::default();
            let visible = prior.visible.get(&use_.scope.stages);
            for (scope, ranges) in &prior.writers {
                ranges.intersections(a, b, |a, b| {
                    let mut missing = |a, b| {
                        source.join(*scope);
                        conflicts.insert(a, b);
                    };
                    if !use_.scope.write
                        && let Some(visible) = visible
                    {
                        visible.gaps(a, b, missing);
                    } else {
                        missing(a, b);
                    }
                });
            }
            if use_.scope.write {
                for (scope, ranges) in &prior.readers {
                    ranges.intersections(a, b, |a, b| {
                        source.join(*scope);
                        conflicts.insert(a, b);
                    });
                }
            }
            let destination = if use_.scope.write {
                use_.scope
            } else {
                // Publish all reads at these stages. Keeping only the actual
                // stages avoids inventing cross-stage visibility on a later use.
                Scope::new(use_.scope.stages, A::MEMORY_READ, false)
            };
            barriers.extend(
                conflicts
                    .into_iter()
                    .map(|(a, b)| barrier(use_.span.buffer.handle, a, b, source, destination)),
            );
        }
        barriers
    }

    pub(crate) fn record(&mut self, uses: &[Use]) {
        for use_ in uses {
            let prior = self.0.entry(use_.span.buffer.handle).or_default();
            let (a, b) = (use_.span.offset, use_.span.offset + use_.span.len);
            if use_.scope.write {
                prior.discard(a, b);
                prior.writers.entry(use_.scope).or_default().insert(a, b);
            } else {
                prior.readers.entry(use_.scope).or_default().insert(a, b);
                if !prior.writers.is_empty() {
                    prior
                        .visible
                        .entry(use_.scope.stages)
                        .or_default()
                        .insert(a, b);
                }
            }
        }
    }

    /// A helper's full release dominates only its own exact ranges.
    pub(crate) fn released(&mut self, uses: &[Use]) {
        for use_ in uses {
            if let Some(prior) = self.0.get_mut(&use_.span.buffer.handle) {
                prior.discard(use_.span.offset, use_.span.offset + use_.span.len);
            }
        }
    }

    pub(crate) fn clear(&mut self) {
        self.0.clear();
    }
}
