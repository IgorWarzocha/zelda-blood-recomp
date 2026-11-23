//! A whole tape owns one argument stream and disjoint preprocess ranges.
//! Draw boundaries do not dictate allocations, but still dictate execution.
use super::{
    Shape,
    changes::Changes,
    layout::{Execution, Layout},
    storage::{RECORD_OFFSET, Storage},
};
use crate::{Error, Pipeline, context::Context};
use ash::vk;
use std::{collections::HashMap, ops::Range, sync::Arc};

struct Fixed {
    layout: Arc<Layout>,
    executable: vk::Pipeline,
    _pipeline: Pipeline,
}

struct Scratch {
    buffer: usize,
    offset: u64,
    bytes: u64,
}

struct Action {
    fixed: usize,
    stream: Range<usize>,
    scratch: Option<Scratch>,
}

pub(crate) struct TapeActions {
    fixed: Vec<Fixed>,
    actions: Vec<Action>,
    explicit: u64,
    stream: Storage,
    scratch: Vec<Storage>,
    previous: Vec<u8>,
}

impl TapeActions {
    pub(crate) fn new<'a>(
        ctx: &Arc<Context>,
        inputs: impl ExactSizeIterator<Item = (&'a Pipeline, &'a Shape, bool)>,
    ) -> Result<Option<Self>, Error> {
        let Some(engine) = &ctx.generated else {
            return Ok(None);
        };
        if ctx
            .caps
            .generated_commands
            .is_none_or(|caps| caps.max_sequences == 0)
        {
            return Ok(None);
        }
        let mut qualifications = HashMap::new();
        let mut fixed = Vec::new();
        let mut scratch_groups = Vec::<vk::MemoryRequirements>::new();
        let mut type_groups = HashMap::new();
        let mut actions = Vec::with_capacity(inputs.len());
        let mut end = RECORD_OFFSET;
        let mut explicit_draws = 0;
        for (pipeline, shape, explicit) in inputs {
            let key = (Arc::as_ptr(&pipeline.0), shape, explicit);
            let (index, required, group) = if let Some(&entry) = qualifications.get(&key) {
                entry
            } else {
                if !Arc::ptr_eq(ctx, &pipeline.0.ctx) {
                    return Err(Error::WrongDevice);
                }
                let Some(executable) = pipeline.executable()? else {
                    return Ok(None);
                };
                let Some(layout) = engine.layout(shape, explicit)? else {
                    return Ok(None);
                };
                let required = layout.requirements(executable, 1);
                let group = if required.size == 0 {
                    None
                } else {
                    if !required.alignment.is_power_of_two() || required.memory_type_bits == 0 {
                        return Ok(None);
                    }
                    Some(
                        *type_groups
                            .entry(required.memory_type_bits)
                            .or_insert_with(|| {
                                let index = scratch_groups.len();
                                scratch_groups.push(vk::MemoryRequirements {
                                    size: 0,
                                    alignment: 1,
                                    memory_type_bits: required.memory_type_bits,
                                });
                                index
                            }),
                    )
                };
                let index = fixed.len();
                fixed.push(Fixed {
                    layout,
                    executable,
                    _pipeline: pipeline.clone(),
                });
                let entry = (index, required, group);
                qualifications.insert(key, entry);
                entry
            };
            let scratch = if let Some(buffer) = group {
                let r = &mut scratch_groups[buffer];
                r.alignment = r.alignment.max(required.alignment);
                let Some(offset) = r.size.checked_next_multiple_of(required.alignment) else {
                    return Ok(None);
                };
                let Some(size) = offset.checked_add(required.size) else {
                    return Ok(None);
                };
                r.size = size;
                Some(Scratch {
                    buffer,
                    offset,
                    bytes: required.size,
                })
            } else {
                None
            };
            // Generated layout admission already requires a word-aligned
            // stride. Contiguous rows therefore keep the Vulkan BDA alignment.
            let Some(next) = end.checked_add(shape.stride() as usize) else {
                return Ok(None);
            };
            actions.push(Action {
                fixed: index,
                stream: end..next,
                scratch,
            });
            explicit_draws += u64::from(explicit);
            end = next;
        }
        let limit = ctx.caps.max_buffer_allocation_bytes;
        if actions.is_empty() || end as u64 > limit || scratch_groups.iter().any(|r| r.size > limit)
        {
            return Ok(None);
        }
        let mut stream = Storage::new(ctx, end as u64, None)?;
        if stream.address == 0 || stream.address % 4 != 0 {
            return Err(Error::Invalid("generated tape argument address alignment"));
        }
        // Preserve the count-address DGC form, including driver predication.
        // Every action is one sequence; no GPU path writes this shared word.
        stream.write_count(1)?;
        let mut scratch = Vec::with_capacity(scratch_groups.len());
        for required in scratch_groups {
            scratch.push(Storage::new(ctx, required.size, Some(required))?);
        }
        Ok(Some(Self {
            fixed,
            actions,
            explicit: explicit_draws,
            stream,
            scratch,
            previous: Vec::new(),
        }))
    }

    pub(crate) fn explicit_draws(&self) -> u64 {
        self.explicit
    }

    /// The tape is exclusive and either unissued or physically retired. Return
    /// publication counts and whether explicit preprocess no longer matches.
    pub(crate) fn publish(
        &mut self,
        pack: impl FnMut(usize, &mut Vec<u8>) -> Result<(), Error>,
        mut changes: Option<&mut Changes>,
    ) -> Result<([u64; 2], bool), Error> {
        let first = self.previous.is_empty();
        let mut explicit_changed = false;
        let (actions, fixed) = (&self.actions, &self.fixed);
        let written = self.stream.publish_rows(
            &mut self.previous,
            actions.iter().map(|action| action.stream.clone()),
            pack,
            |index, changed, old, new| {
                let layout = &fixed[actions[index].fixed].layout;
                explicit_changed |= changed && layout.explicit;
                if let Some(probe) = changes.as_deref_mut() {
                    probe.row(
                        &layout.shape,
                        layout.explicit,
                        changed.then_some((old, new)),
                    );
                }
            },
        )?;
        let payload = self.stream.size - RECORD_OFFSET as u64;
        let count_bytes = if first { 4 } else { 0 };
        Ok((
            [payload + count_bytes, written + count_bytes],
            explicit_changed,
        ))
    }

    pub(crate) fn record(
        &self,
        draw: usize,
        command: vk::CommandBuffer,
        preprocess: Option<vk::CommandBuffer>,
    ) {
        let action = &self.actions[draw];
        let fixed = &self.fixed[action.fixed];
        let scratch = action.scratch.as_ref().map_or([0; 2], |range| {
            [
                self.scratch[range.buffer].address + range.offset,
                range.bytes,
            ]
        });
        fixed.layout.record_execution(
            command,
            preprocess.filter(|_| fixed.layout.explicit),
            fixed.executable,
            Execution {
                indirect: [
                    self.stream.address + action.stream.start as u64,
                    action.stream.len() as u64,
                ],
                scratch,
                count_address: self.stream.address,
                capacity: 1,
            },
            1,
        );
    }

    pub(crate) fn retained_bytes(&self) -> u64 {
        self.stream.size
            + self.previous.capacity() as u64
            + self.scratch.iter().map(|s| s.size).sum::<u64>()
            + (self.fixed.capacity() * std::mem::size_of::<Fixed>()
                + self.actions.capacity() * std::mem::size_of::<Action>()) as u64
    }

    pub(crate) fn recording_work(&self) -> [u64; 4] {
        [
            1,
            self.scratch.len() as u64,
            self.fixed.len() as u64,
            self.actions.len() as u64,
        ]
    }
}
