//! Original indexed operands for the opt-in CPU publication witness.
use crate::{Draw, DrawArgs, PhysicalSlice, Program, Submission, commands::Op};

impl Program {
    /// Original source order, before material linking and physical grouping.
    pub fn diagnostic_indexed_at(&self, op: usize) -> Option<&Draw> {
        let Op::Launch(launch) = self.0.source.ops.get(op)? else {
            return None;
        };
        let draw = launch.draw()?;
        matches!(
            draw.args,
            DrawArgs::Indexed(_) | DrawArgs::Indirect { indexed: true, .. }
        )
        .then_some(draw)
    }
}

impl Draw {
    pub fn diagnostic_vertex_rows(
        &self,
    ) -> Option<(
        &[ash::vk::VertexInputBindingDescription2EXT<'static>],
        &[ash::vk::VertexInputAttributeDescription2EXT<'static>],
    )> {
        Some(self.vertex_input.as_ref()?.diagnostic_rows())
    }
}

impl PhysicalSlice {
    pub fn diagnostic_buffer_offset(&self) -> u64 {
        self.span.offset
    }
}

impl Submission {
    /// Join this exact receipt to the existing physical retirement trace.
    pub fn diagnostic_timeline(&self) -> u64 {
        self.timeline.trace_id
    }
}
