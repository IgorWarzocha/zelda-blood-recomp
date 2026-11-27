//! A whole tape owns one argument stream and disjoint preprocess ranges.
//! Compatible adjacent records share one native action and preprocess range.
use super::{
    Field,
    changes::Changes,
    layout::{Execution, Layout},
    ordinals, roots,
    storage::Storage,
};
use crate::{Error, Pipeline, context::Context, execute::Launch};
use ash::vk;
use std::{collections::HashMap, ops::Range, sync::Arc};

struct Fixed {
    layout: Arc<Layout>,
    executable: vk::Pipeline,
    _pipeline: Pipeline,
    max_draw_count: u32,
}

struct Scratch {
    buffer: usize,
    offset: u64,
    bytes: u64,
}

struct Action {
    fixed: usize,
    count: u32,
    stream: Range<usize>,
    scratch: Option<Scratch>,
    roots: Range<usize>,
    ordinals: Range<usize>,
}

pub(crate) struct TapeActions {
    fixed: Vec<Fixed>,
    actions: Vec<Action>,
    regions: u64,
    explicit: u64,
    stream: Storage,
    scratch: Vec<Storage>,
    previous: Vec<u8>,
    roots: Option<roots::Roots>,
    ordinals: Option<ordinals::Slots>,
    ordinary_root_control: bool,
}

impl TapeActions {
    pub(crate) fn new<'a>(
        ctx: &Arc<Context>,
        regions: u64,
        mut inputs: impl ExactSizeIterator<Item = (&'a Launch, bool, u32)> + Clone,
    ) -> Result<Option<Self>, Error> {
        let Some(engine) = &ctx.generated else {
            return Ok(None);
        };
        let Some(caps) = ctx
            .caps
            .generated_commands
            .filter(|caps| caps.max_sequences != 0)
        else {
            return Ok(None);
        };
        let mut qualifications = HashMap::new();
        let mut fixed = Vec::new();
        let mut scratch_groups = Vec::<vk::MemoryRequirements>::new();
        let mut type_groups = HashMap::new();
        let mut actions = Vec::<Action>::with_capacity(inputs.len());
        let mut end = 0usize;
        let mut explicit_draws = 0;
        let mut roots = roots::Plan::default();
        let mut ordinals = ordinals::Plan::default();
        while let Some((launch, explicit, count)) = inputs.next() {
            let pipeline = launch.generated_pipeline();
            let shape = launch
                .generated_shape()
                .ok_or(Error::Invalid("generated tape shape"))?;
            let operands = launch.generated_inputs()?;
            if count > caps.max_sequences {
                return Ok(None);
            }
            let max_draw_count = if shape.kind.indirect() && count != 0 {
                std::iter::once(launch)
                    .chain(
                        inputs
                            .clone()
                            .take(count as usize - 1)
                            .map(|(launch, _, _)| launch),
                    )
                    .map(Launch::generated_draw_count)
                    .max()
                    .unwrap()
                    .max(1)
            } else {
                1
            };
            if shape.kind.indirect() && u64::from(count) * u64::from(max_draw_count) >= 1 << 24 {
                return Ok(None);
            }
            let key = (
                Arc::as_ptr(&pipeline.0),
                shape,
                explicit,
                count,
                max_draw_count,
            );
            let (index, required, group) = if count == 0 {
                let head = actions
                    .last()
                    .ok_or(Error::Invalid("generated tape region head"))?;
                (head.fixed, vk::MemoryRequirements::default(), None)
            } else if let Some(&entry) = qualifications.get(&key) {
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
                let required = layout.requirements(executable, count, max_draw_count);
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
                    max_draw_count,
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
                count,
                stream: end..next,
                scratch,
                roots: if explicit {
                    roots.add(operands.roots, operands.root_count)
                } else {
                    0..0
                },
                ordinals: if explicit
                    && operands
                        .roots
                        .iter()
                        .any(|(_, root)| matches!(root, crate::StageRoot::Image(_)))
                {
                    ordinals.add(operands.ordinals)
                } else {
                    0..0
                },
            });
            explicit_draws += u64::from(explicit);
            end = next;
        }
        let limit = ctx.caps.max_buffer_allocation_bytes;
        if actions.is_empty() || end as u64 > limit || scratch_groups.iter().any(|r| r.size > limit)
        {
            return Ok(None);
        }
        let stream = Storage::new(ctx, end as u64, None)?;
        if stream.address == 0 || stream.address % 4 != 0 {
            return Err(Error::Invalid("generated tape argument address alignment"));
        }
        let mut scratch = Vec::with_capacity(scratch_groups.len());
        for required in scratch_groups {
            scratch.push(Storage::new(ctx, required.size, Some(required))?);
        }
        static ORDINARY_ROOT_CONTROL: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        Ok(Some(Self {
            fixed,
            actions,
            regions,
            explicit: explicit_draws,
            stream,
            scratch,
            previous: Vec::new(),
            roots: roots.allocate(ctx)?,
            ordinals: ordinals.allocate(ctx)?,
            ordinary_root_control: *ORDINARY_ROOT_CONTROL.get_or_init(|| {
                std::env::var_os("ZELDA_DIAG_TAPE_ORDINARY_STAGE_ROOTS").is_some_and(|v| v == "1")
            }),
        }))
    }

    pub(crate) fn explicit_draws(&self) -> u64 {
        self.explicit
    }

    /// The tape is exclusive and either unissued or physically retired. Return
    /// publication counts and whether explicit preprocess no longer matches.
    pub(crate) fn publish<'a>(
        &mut self,
        launches: impl ExactSizeIterator<Item = &'a Launch>,
        mut changes: Option<&mut Changes>,
        mut root_work: Option<&mut [u64; 6]>,
    ) -> Result<([u64; 2], bool), Error> {
        if launches.len() != self.actions.len() {
            return Err(Error::Invalid("retained tape action count"));
        }
        let (mut written, mut explicit_changed) = (0, false);
        for (action, launch) in self.actions.iter().zip(launches) {
            let layout = &self.fixed[action.fixed].layout;
            let inputs = launch.generated_inputs()?;
            let changed =
                self.stream
                    .publish(&mut self.previous, action.stream.clone(), |row| {
                        let mut emit = |field: Field, bytes: &[u8]| -> Result<(), Error> {
                            let written = row.write(bytes)?;
                            if let Some(probe) = changes.as_deref_mut() {
                                probe.written(layout.explicit, field, written);
                            }
                            Ok(())
                        };
                        let patched = roots::publish(
                            if layout.explicit {
                                self.roots.as_mut()
                            } else {
                                None
                            },
                            action.roots.clone(),
                            inputs.roots,
                            inputs.root_count,
                            self.ordinary_root_control,
                            |bytes| emit(Field::Roots, bytes),
                            root_work.as_deref_mut().map(|work| &mut work[..3]),
                        )?;
                        if layout.explicit
                            && let Some(work) = root_work.as_deref_mut()
                        {
                            work[2] += u64::from(!patched || self.ordinary_root_control);
                            work[5] += inputs
                                .ordinals
                                .iter()
                                .filter(|table| table.address != 0)
                                .count() as u64;
                        }
                        if patched
                            && !action.ordinals.is_empty()
                            && let Some(ordinals) = &mut self.ordinals
                        {
                            ordinals.publish(
                                action.ordinals.clone(),
                                inputs.ordinals,
                                inputs.heap,
                                |bytes| emit(Field::Heap, bytes),
                                root_work.as_deref_mut().map(|work| &mut work[3..]),
                            )?;
                        } else {
                            emit(Field::Heap, inputs.heap)?;
                        }
                        launch
                            .draw()
                            .ok_or(Error::Invalid("generated non-draw launch"))?
                            .visit_generated_inputs(&mut emit)
                    })?;
            written += changed as u64;
            explicit_changed |= changed != 0 && layout.explicit;
            if let Some(probe) = changes.as_deref_mut() {
                probe.row(layout.explicit);
            }
        }
        Ok(([self.stream.size, written], explicit_changed))
    }

    pub(crate) fn record(
        &self,
        draw: usize,
        command: vk::CommandBuffer,
        preprocess: Option<vk::CommandBuffer>,
    ) {
        let action = &self.actions[draw];
        assert_ne!(action.count, 0, "generated tape region tail");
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
                    u64::from(fixed.layout.shape.stride()) * u64::from(action.count),
                ],
                scratch,
                // Exact ordered sequences, without a count load. The original
                // guest gate applies to every draw in this region.
            },
            action.count,
            fixed.max_draw_count,
        );
    }

    pub(crate) fn retained_bytes(&self) -> u64 {
        self.stream.leased_bytes()
            + self.previous.capacity() as u64
            + (self.scratch.capacity() * std::mem::size_of::<Storage>()) as u64
            + self.scratch.iter().map(Storage::leased_bytes).sum::<u64>()
            + self.roots.as_ref().map_or(0, roots::Roots::retained_bytes)
            + self
                .ordinals
                .as_ref()
                .map_or(0, ordinals::Slots::retained_bytes)
            + (self.fixed.capacity() * std::mem::size_of::<Fixed>()
                + self.actions.capacity() * std::mem::size_of::<Action>()) as u64
    }

    pub(crate) fn recording_work(&self) -> [u64; 4] {
        [
            1,
            self.scratch.len() as u64,
            self.fixed.len() as u64,
            self.regions,
        ]
    }
}
