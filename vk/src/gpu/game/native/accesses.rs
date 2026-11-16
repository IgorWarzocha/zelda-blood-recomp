//! Native BDA declarations and the caller's per-stage span permission contract.
use super::{GameRenderer, NativeBufferUse, NativeRoots};
use crate::{
    Error,
    gpu::game::dependencies::{Access, shader_stages},
};
use ash::vk::{self, Handle};

#[derive(Clone, Copy)]
struct Span {
    buffer: vk::Buffer,
    start: u64,
    end: u64,
    stage: vk::PipelineStageFlags2,
    write: bool,
}

impl GameRenderer {
    pub(in crate::gpu::game) fn native_accesses(
        &self,
        roots: &NativeRoots,
        uses: &[NativeBufferUse],
        stages: vk::ShaderStageFlags,
    ) -> Result<Vec<Access>, Error> {
        if !self.logical.buffer_device_address {
            return Err(Error::Unsupported);
        }
        for bit in 0..8 {
            if stages.as_raw() & (1 << bit) != 0
                && (roots[bit] == 0 || !uses.iter().any(|u| u.stages.as_raw() & (1 << bit) != 0))
            {
                return Err(Error::Memory);
            }
        }
        let mut accesses = Vec::with_capacity(uses.len());
        let mut spans = Vec::with_capacity(uses.len());
        for usage in uses {
            let Some(buffer) = self.buffers.get(&usage.buffer) else {
                eprintln!(
                    "vk.native_access_missing buffer={} offset={} size={} stages={:?} write={} consumer_stages={stages:?}; prepared native BDA input has no live logical buffer owner",
                    usage.buffer, usage.offset, usage.size, usage.stages, usage.write,
                );
                return Err(Error::Missing);
            };
            let end = usage
                .offset
                .checked_add(usage.size)
                .filter(|&end| end <= buffer.size)
                .ok_or(Error::Memory)?;
            if usage.size == 0 || usage.stages.is_empty() || !stages.contains(usage.stages) {
                return Err(Error::Memory);
            }
            if buffer.is_imported() {
                accesses.push(self.buffer_range_access(
                    usage.buffer,
                    usage.offset,
                    usage.size,
                    shader_stages(usage.stages),
                    usage.write,
                ));
                continue;
            }
            for bit in 0..8 {
                let shader = vk::ShaderStageFlags::from_raw(1 << bit);
                if usage.stages.contains(shader) {
                    spans.push(Span {
                        buffer: buffer.buffer,
                        start: usage.offset,
                        end,
                        stage: shader_stages(shader),
                        write: usage.write,
                    });
                }
            }
        }
        spans.sort_unstable_by_key(|s| (s.buffer.as_raw(), s.stage.as_raw(), s.start, s.end));
        let mut count = 0;
        for index in 0..spans.len() {
            let span = spans[index];
            if count != 0 {
                let previous = &mut spans[count - 1];
                if previous.buffer == span.buffer
                    && previous.stage == span.stage
                    && span.start <= previous.end
                {
                    previous.end = previous.end.max(span.end);
                    previous.write |= span.write;
                    continue;
                }
            }
            spans[count] = span;
            count += 1;
        }
        // NVN's per-stage guard directory coalesces touching physical spans
        // and unions their permissions. Unresolved stores can then reach a
        // neighbouring admitted read range. Match that contract for native
        // components; ordinary descriptors retain exact overlap permissions.
        accesses.extend(spans[..count].iter().map(|span| {
            Access::private_buffer_range(
                span.buffer,
                span.start,
                span.end - span.start,
                span.stage,
                span.write,
            )
        }));
        Ok(accesses)
    }
}
