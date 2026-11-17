//! Apply ordered preparation recipes to the queue's current inherited inputs.
use super::*;
use crate::{
    native::replay::Range,
    recording::{Commands, PreparationAction as Action},
};
mod queue;
pub(super) use queue::QueueState;

pub(super) struct Inputs {
    pub(super) uniforms: Vec<Range>,
    pub(super) storage: Vec<Range>,
    pub(super) fixed: Vec<Range>,
    pub(super) roots: Vec<snapshots::NativeRoot>,
}

impl Runtime {
    pub(super) fn prepare_inputs(
        &mut self,
        queue: u64,
        commands: &Commands,
    ) -> Result<Inputs, Error> {
        let mut bindings = self
            .asynchronous
            .bindings
            .get(&queue)
            .copied()
            .unwrap_or([[Default::default(); 18]; 8]);
        let mut storage = self
            .asynchronous
            .storage_bindings
            .get(&queue)
            .copied()
            .unwrap_or([[Default::default(); 16]; 8]);
        let mut programs = self
            .asynchronous
            .program_bindings
            .get(&queue)
            .copied()
            .unwrap_or([None; 8]);
        let mut transfers = self
            .asynchronous
            .transfer_inputs
            .get(&queue)
            .cloned()
            .unwrap_or_default();
        let mut vertices = self
            .asynchronous
            .vertex_inputs
            .get(&queue)
            .cloned()
            .unwrap_or_default();
        let mut native = self
            .asynchronous
            .native_roots
            .get(&queue)
            .cloned()
            .unwrap_or_default();
        let mut uniforms = super::uniforms::Uniforms::new(&bindings);
        let mut storage_ranges = Vec::new();
        let mut storage_selection = super::storage::Selection::default();
        let mut fixed = Vec::new();
        let mut roots = Vec::new();
        let mut recipes = super::native_roots::Recipes::default();
        for (start, action) in commands.actions() {
            match action {
                Action::Program { serial, stages } => self.capture_program_binding(
                    &mut programs,
                    *serial,
                    stages.ok_or(Error::Argument)?,
                )?,
                Action::Buffer {
                    storage: is_storage,
                    slot,
                    range,
                } => {
                    let (stage, slot) = slot.ok_or(Error::Argument)?;
                    let range = Range {
                        address: range.address.value(),
                        size: range.size,
                    };
                    if *is_storage {
                        storage[stage][slot] = range;
                        storage_selection.bind(stage, slot);
                    } else {
                        bindings[stage][slot] = range;
                        uniforms.bind(stage, slot, range);
                    }
                }
                Action::Root { cursor, target } => {
                    let target = target.ok_or(Error::Argument)?;
                    // Only the words may vary per invocation; the destination
                    // and ordered action are owned by the immutable version.
                    let Some(Body::PushConst(push)) = commands.get(start + cursor) else {
                        return Err(Error::Argument);
                    };
                    let Operand::Immediate(words) = &push.words else {
                        return Err(Error::Argument);
                    };
                    native.push(target, words);
                }
                Action::Attributes {
                    valid_slots,
                    streams,
                } => {
                    if !valid_slots {
                        return Err(Error::Argument);
                    }
                    vertices.attributes(*streams);
                }
                Action::Vertices { slots, values } => {
                    vertices.buffers(slots.clone().ok_or(Error::Argument)?, values)
                }
                Action::Stride { original, decoded } => {
                    let (index, stride) = decoded.ok_or_else(|| Error::Argument.context(format!(
                        "queued transfer stride image={} stride={}; expected image 0..2 and nonnegative stride",
                        original.image, original.stride,
                    )))?;
                    transfers.set_stride(index, stride);
                }
                Action::Transfer(copy) => {
                    transfers.copy_buffer_to_texture(self, copy, &mut fixed)?
                }
                Action::Fixed(range) => {
                    let range = range.ok_or(Error::Argument)?;
                    fixed.push(Range {
                        address: range.address.value(),
                        size: range.size,
                    });
                }
                Action::MeshIndirect { draw, stride } => {
                    indirect::capture_mesh(draw, *stride, &mut fixed)?
                }
                Action::FetchVertices => vertices.capture(&mut fixed)?,
                Action::Consumer {
                    cursor,
                    groups,
                    stages,
                    storage: compute,
                } => {
                    if let Some(compute) = compute {
                        self.capture_storage_consumers(
                            *compute,
                            &programs,
                            &storage,
                            &mut storage_selection,
                            &mut storage_ranges,
                        )?;
                    }
                    self.capture_native_roots(
                        &mut recipes,
                        start + cursor,
                        *groups,
                        stages,
                        &programs,
                        &bindings,
                        &storage,
                        &native,
                        &mut uniforms,
                        &mut roots,
                        &mut storage_ranges,
                    )?;
                }
            }
        }
        storage_selection.record();
        storage_ranges.sort_unstable_by_key(|r| (r.address, r.size));
        storage_ranges.dedup_by_key(|r| (r.address, r.size));
        fixed.sort_unstable_by_key(|r| (r.address, r.size));
        fixed.dedup_by_key(|r| (r.address, r.size));
        self.asynchronous.bindings.insert(queue, bindings);
        self.asynchronous.storage_bindings.insert(queue, storage);
        self.asynchronous.program_bindings.insert(queue, programs);
        self.asynchronous.vertex_inputs.insert(queue, vertices);
        self.asynchronous.transfer_inputs.insert(queue, transfers);
        self.asynchronous.native_roots.insert(queue, native);
        Ok(Inputs {
            uniforms: uniforms.into_ranges(),
            storage: storage_ranges,
            fixed,
            roots,
        })
    }
}
