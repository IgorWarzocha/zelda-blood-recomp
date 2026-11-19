//! Coverage retained after actual input admission, never a new source grant.
use super::{CapturedInputPart, Error, Revision, Span};
use crate::native::DeviceSession;
use std::ops::Range;

const MAX_COPY_INTERVALS: usize = 128;

#[derive(Clone, Copy)]
pub(super) enum Coverage {
    Cpu,
    Gpu,
    Mixed,
    Unproven,
}

pub(super) enum Inputs {
    Cpu,
    // Request-relative intervals whose immutable inputs were actually seeded
    // or matched an existing copy. The complement had complete native coverage.
    Mixed(Box<[Range<u64>]>),
}

impl Inputs {
    // Classify the original complete receipt, including on subwindow reuse.
    // A mixed parent's subwindow does not become a new CPU/GPU source proof.
    pub(super) fn coverage(&self) -> Coverage {
        match self {
            Self::Cpu => Coverage::Cpu,
            Self::Mixed(copies) if copies.is_empty() => Coverage::Gpu,
            Self::Mixed(_) => Coverage::Mixed,
        }
    }

    pub(super) fn admitted(
        parts: &[CapturedInputPart],
        size: u64,
        fully_covered: bool,
    ) -> Option<Self> {
        if size == 0 || !fully_covered {
            return None;
        }
        let mut end = 0;
        let mut complete_cpu = true;
        for part in parts {
            if part.output.start < end
                || part.output.end <= part.output.start
                || part.output.end > size
            {
                return None;
            }
            complete_cpu &= !part.completed_gpu && part.output.start == end;
            end = part.output.end;
        }
        if complete_cpu && end == size {
            return Some(Self::Cpu);
        }
        let mut copies: Vec<Range<u64>> = Vec::new();
        for part in parts {
            if let Some(previous) = copies.last_mut()
                && previous.end == part.output.start
            {
                previous.end = part.output.end;
            } else {
                // Optional receipts keep bounded metadata and no source Arcs.
                if copies.len() == MAX_COPY_INTERVALS {
                    return None;
                }
                copies.push(part.output.clone());
            }
        }
        Some(Self::Mixed(copies.into_boxed_slice()))
    }

    pub(super) fn observe(
        &self,
        runtime: &DeviceSession,
        span: Span,
        original: Option<(Revision, u64)>,
    ) -> Result<Option<(Revision, u64)>, Error> {
        match self {
            Self::Cpu => Ok(runtime
                .queued_input_range_revision(span)?
                .map(|revision| (revision, revision.2))),
            Self::Mixed(copies) => runtime.queued_input_copy_revision(span, copies, original),
        }
    }

    // Fresh retention still checks the WHOLE original observation, including
    // native holes. Its copied maximum cannot be taken after a rejected plan.
    pub(super) fn same_source(&self, original: Revision, current: Revision) -> bool {
        match self {
            // Appended historical captures cannot replace a complete CPU input.
            Self::Cpu => (original.0, original.1, original.2) == (current.0, current.1, current.2),
            // A new capture could fill or supersede a former native complement.
            // Keep the original packet layout as well as its exact invalidation.
            Self::Mixed(_) => original == current,
        }
    }

    pub(super) fn mixed(&self) -> bool {
        matches!(self, Self::Mixed(_))
    }
}
