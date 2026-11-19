//! Apply ordered preparation recipes to the queue's current inherited inputs.
use super::*;
use crate::native::DeviceSession;
use crate::{
    native::replay::Range,
    recording::{Commands, PreparationAction as Action},
};
mod queue;
pub(in crate::native::asynchronous) use queue::QueueState;

pub(super) struct Inputs {
    pub(super) uniforms: Vec<crate::native::constant_window::Capture>,
    pub(super) storage: Vec<Range>,
    pub(super) root_storage: Vec<Range>,
    pub(super) fixed: Vec<Range>,
    pub(super) roots: CapturedRoots,
}

impl DeviceSession {
    pub(super) fn prepare_inputs(
        &mut self,
        version: &mut QueueState,
        commands: &Commands,
    ) -> Result<Inputs, Error> {
        let QueueState {
            uniforms: bindings,
            storage,
            programs,
            transfers,
            vertices,
            roots: native,
        } = version;
        let mut uniforms = super::uniforms::Uniforms::new(bindings);
        let mut storage_ranges = Vec::new();
        let mut root_ranges = Vec::new();
        let mut storage_selection = super::storage::Selection::default();
        let mut fixed = Vec::new();
        let mut roots = CapturedRoots::default();
        let mut recipes = super::native_roots::Recipes::default();
        for (start, action) in commands.actions() {
            match action {
                Action::Program { serial, stages } => {
                    self.capture_program_binding(programs, *serial, stages.ok_or(Error::Argument)?)?
                }
                Action::Buffer(binding) => {
                    let binding = binding.ok_or(Error::Argument)?;
                    let range = Range {
                        address: binding.range.address.value(),
                        size: binding.range.size,
                    };
                    if binding.storage {
                        storage[binding.stage][binding.slot] = range;
                        storage_selection.bind(binding.stage, binding.slot);
                    } else {
                        bindings[binding.stage][binding.slot] = range;
                        uniforms.bind(binding.stage, binding.slot, range);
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
                            programs,
                            storage,
                            &mut storage_selection,
                            &mut storage_ranges,
                        )?;
                    }
                    self.capture_native_roots(
                        &mut recipes,
                        start + cursor,
                        *groups,
                        stages,
                        programs,
                        bindings,
                        storage,
                        native,
                        &mut uniforms,
                        &mut roots,
                        &mut root_ranges,
                    )?;
                }
            }
        }
        storage_selection.record();
        fixed.sort_unstable_by_key(|r| (r.address, r.size));
        fixed.dedup_by_key(|r| (r.address, r.size));
        Ok(Inputs {
            uniforms: uniforms.into_ranges(),
            storage: storage_ranges,
            root_storage: root_ranges,
            fixed,
            roots,
        })
    }
}
