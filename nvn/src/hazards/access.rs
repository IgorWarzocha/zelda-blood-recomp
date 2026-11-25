//! Immutable physical buffer uses, with mixed aliases joined before recording.
use crate::allocation::{Buffer, Span};
use ash::vk;
use std::{collections::HashMap, sync::Arc};
use vk::{AccessFlags2 as A, PipelineStageFlags2 as P};

#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
pub(crate) struct Scope {
    pub(crate) stages: P,
    pub(crate) access: A,
    pub(crate) write: bool,
}

impl Scope {
    pub(crate) fn new(stages: P, access: A, write: bool) -> Self {
        Self {
            stages,
            access,
            write,
        }
    }

    pub(crate) fn join(&mut self, other: Self) {
        self.stages |= other.stages;
        self.access |= other.access;
        self.write |= other.write;
    }
}

#[derive(Clone)]
pub(crate) struct Use {
    pub(crate) span: Span,
    pub(crate) scope: Scope,
}

#[derive(Clone, Copy)]
pub(crate) struct UseRef<'a> {
    pub(crate) span: &'a Span,
    pub(crate) scope: Scope,
}
impl Use {
    pub(crate) fn borrow(&self) -> UseRef<'_> {
        UseRef {
            span: &self.span,
            scope: self.scope,
        }
    }
}

#[derive(Default)]
pub(crate) struct Uses(HashMap<vk::Buffer, (Arc<Buffer>, Vec<(u64, u64, Scope)>)>);

impl Uses {
    pub(crate) fn add(&mut self, span: &Span, scope: Scope) {
        if span.len != 0 {
            let ranges = &mut self
                .0
                .entry(span.buffer.handle)
                .or_insert_with(|| (span.buffer.clone(), Vec::new()))
                .1;
            let end = span.offset + span.len;
            if let Some((a, b, old)) = ranges.last_mut()
                && *old == scope
                && span.offset <= *b
                && *a <= end
            {
                *a = (*a).min(span.offset);
                *b = (*b).max(end);
            } else {
                ranges.push((span.offset, end, scope));
            }
        }
    }

    pub(crate) fn finish(self) -> Vec<Use> {
        let mut result = Vec::<Use>::new();
        for (_, (buffer, mut ranges)) in self.0 {
            // Original immutable metadata commonly contributes one scope to an
            // allocation. Preserve its exact union without reconstructing two
            // edges per range and 128 per-bit reference counts on every use.
            if let Some(&(_, _, scope)) = ranges.first()
                && ranges.iter().all(|range| range.2 == scope)
            {
                if scope.stages.is_empty() {
                    continue;
                }
                ranges.sort_unstable_by_key(|&(start, _, _)| start);
                let (mut start, mut end, _) = ranges[0];
                for &(next, next_end, _) in &ranges[1..] {
                    if next <= end {
                        end = end.max(next_end);
                    } else {
                        result.push(Use {
                            span: Span {
                                buffer: buffer.clone(),
                                offset: start,
                                len: end - start,
                            },
                            scope,
                        });
                        (start, end) = (next, next_end);
                    }
                }
                result.push(Use {
                    span: Span {
                        buffer,
                        offset: start,
                        len: end - start,
                    },
                    scope,
                });
                continue;
            }
            let mut edges = Vec::with_capacity(ranges.len() * 2);
            for (a, b, scope) in ranges {
                edges.push((a, true, scope));
                edges.push((b, false, scope));
            }
            edges.sort_unstable_by_key(|(at, _, _)| *at);
            let mut union = Union::default();
            let mut previous = 0;
            for (at, enter, scope) in edges {
                if at != previous && !union.scope.stages.is_empty() {
                    if let Some(last) = result.last_mut()
                        && last.span.buffer.handle == buffer.handle
                        && last.span.offset + last.span.len == previous
                        && last.scope == union.scope
                    {
                        last.span.len += at - previous;
                    } else {
                        result.push(Use {
                            span: Span {
                                buffer: buffer.clone(),
                                offset: previous,
                                len: at - previous,
                            },
                            scope: union.scope,
                        });
                    }
                }
                union.change(scope, enter);
                previous = at;
            }
        }
        result
    }
}

struct Union {
    scope: Scope,
    stages: [u32; 64],
    access: [u32; 64],
    writers: u32,
}

impl Default for Union {
    fn default() -> Self {
        Self {
            scope: Scope::default(),
            stages: [0; 64],
            access: [0; 64],
            writers: 0,
        }
    }
}

impl Union {
    fn bits(counts: &mut [u32; 64], mut bits: u64, add: bool, result: &mut u64) {
        while bits != 0 {
            let bit = bits.trailing_zeros() as usize;
            let mask = 1u64 << bit;
            if add {
                counts[bit] += 1;
            } else {
                counts[bit] -= 1;
            }
            if counts[bit] != 0 {
                *result |= mask;
            } else {
                *result &= !mask;
            }
            bits &= !mask;
        }
    }

    fn change(&mut self, scope: Scope, add: bool) {
        let (mut stages, mut access) = (self.scope.stages.as_raw(), self.scope.access.as_raw());
        Self::bits(&mut self.stages, scope.stages.as_raw(), add, &mut stages);
        Self::bits(&mut self.access, scope.access.as_raw(), add, &mut access);
        if scope.write {
            if add {
                self.writers += 1;
            } else {
                self.writers -= 1;
            }
        }
        self.scope = Scope::new(P::from_raw(stages), A::from_raw(access), self.writers != 0);
    }
}

pub(crate) fn barrier(
    handle: vk::Buffer,
    a: u64,
    b: u64,
    src: Scope,
    dst: Scope,
) -> vk::BufferMemoryBarrier2<'static> {
    vk::BufferMemoryBarrier2::default()
        .buffer(handle)
        .offset(a)
        .size(b - a)
        .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .src_stage_mask(src.stages)
        .src_access_mask(src.access)
        .dst_stage_mask(dst.stages)
        .dst_access_mask(dst.access)
}

pub(crate) fn entry(uses: &[Use], caps: &crate::GpuCaps) -> Vec<vk::BufferMemoryBarrier2<'static>> {
    let mut shaders = P::VERTEX_SHADER | P::FRAGMENT_SHADER | P::COMPUTE_SHADER;
    if caps.core.geometry_shader != 0 {
        shaders |= P::GEOMETRY_SHADER;
    }
    if caps.core.tessellation_shader != 0 {
        shaders |= P::TESSELLATION_CONTROL_SHADER | P::TESSELLATION_EVALUATION_SHADER;
    }
    if caps.mesh_shader {
        shaders |= P::MESH_SHADER_EXT;
    }
    if caps.task_shader {
        shaders |= P::TASK_SHADER_EXT;
    }
    // Buffers cannot be attachment or rasterisation outputs. An external
    // buffer writer is a shader or transfer; only a new writer additionally
    // needs earlier index, vertex and indirect reads to finish. Host writes
    // are published by queue submission after the retained upload receipt.
    let writers = shaders | P::ALL_TRANSFER;
    let readers = writers | P::VERTEX_ATTRIBUTE_INPUT | P::INDEX_INPUT | P::DRAW_INDIRECT;
    uses.iter()
        .map(|use_| {
            // Only predicate pages can have outstanding conditional reads.
            // Preserve replay ordering for the same word without adding that
            // reader domain to unrelated guest buffer writers.
            let readers = if use_.span.buffer.conditional {
                readers | P::CONDITIONAL_RENDERING_EXT
            } else {
                readers
            };
            barrier(
                use_.span.buffer.handle,
                use_.span.offset,
                use_.span.offset + use_.span.len,
                Scope::new(
                    if use_.scope.write { readers } else { writers },
                    if use_.scope.write {
                        A::MEMORY_READ | A::MEMORY_WRITE
                    } else {
                        A::MEMORY_WRITE
                    },
                    true,
                ),
                use_.scope,
            )
        })
        .collect()
}
