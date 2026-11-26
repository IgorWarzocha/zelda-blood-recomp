//! An ordinary dispatch can be a fixed command in a mixed tape. Only the
//! command arguments and native binding must match: indirect contents are
//! read from the original device producer at execution, not at tape admission.
use super::*;
use crate::{allocation::Buffer, pipeline::Installed};
use std::sync::Weak;

pub(crate) struct DispatchIdentity {
    pipeline: Weak<Installed>,
    binding: Weak<plan::Binding>,
    roots: crate::operands::FixedRoots,
    arguments: Arguments,
}

enum Arguments {
    Direct([u32; 3]),
    Indirect(Weak<Buffer>, u64),
}

impl DispatchIdentity {
    pub(crate) fn capture(launch: &Launch) -> Option<Self> {
        let arguments = match launch.action {
            Action::Dispatch(groups) => Arguments::Direct(groups),
            Action::Indirect(ref slice) => {
                Arguments::Indirect(Arc::downgrade(&slice.span.buffer), slice.span.offset)
            }
            Action::Draw(_) => return None,
        };
        Some(Self {
            pipeline: Arc::downgrade(&launch.pipeline.0),
            binding: Arc::downgrade(launch.resources.binding()?),
            roots: crate::operands::FixedRoots::new(&launch.packet.roots),
            arguments,
        })
    }

    pub(crate) fn operand_bytes(&self) -> u64 {
        self.roots.bytes()
    }

    pub(crate) fn live(&self) -> bool {
        self.pipeline.strong_count() != 0
            && self.binding.strong_count() != 0
            && match &self.arguments {
                Arguments::Direct(_) => true,
                Arguments::Indirect(buffer, _) => buffer.strong_count() != 0,
            }
    }

    pub(crate) fn matches(&self, launch: &Launch) -> bool {
        self.pipeline.as_ptr() == Arc::as_ptr(&launch.pipeline.0)
            && launch
                .resources
                .binding()
                .is_some_and(|binding| self.binding.as_ptr() == Arc::as_ptr(binding))
            && self.roots.matches(&launch.packet.roots)
            && match (&self.arguments, &launch.action) {
                (Arguments::Direct(old), Action::Dispatch(new)) => old == new,
                (Arguments::Indirect(buffer, offset), Action::Indirect(slice)) => {
                    buffer.as_ptr() == Arc::as_ptr(&slice.span.buffer)
                        && *offset == slice.span.offset
                }
                _ => false,
            }
    }
}
