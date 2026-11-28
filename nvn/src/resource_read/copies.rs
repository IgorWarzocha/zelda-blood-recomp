//! Packed readback slots are disjoint and private. Group consecutive source
//! reads by original Buffer without widening their exact transfer ranges.
use crate::{
    Error, PhysicalSlice, Recorder,
    allocation::{Buffer, Span},
    commands::{CopyOrigin, Op},
    context::Context,
};
use ash::vk;
use std::{collections::HashSet, sync::Arc};

const REGIONS_PER_COPY: usize = 1024;

#[derive(Clone)]
pub(crate) struct CopyRegions {
    source: Arc<Buffer>,
    target: Arc<Buffer>,
    regions: Vec<vk::BufferCopy2<'static>>,
}

impl CopyRegions {
    pub(crate) fn record(&self, ctx: &Context, cmd: vk::CommandBuffer) {
        let info = vk::CopyBufferInfo2::default()
            .src_buffer(self.source.handle)
            .dst_buffer(self.target.handle)
            .regions(&self.regions);
        unsafe { ctx.vk.cmd_copy_buffer2(cmd, &info) }
    }

    pub(crate) fn visit(&self, mut use_: impl FnMut(&Span, &Span)) {
        let mut src = Span {
            buffer: self.source.clone(),
            offset: 0,
            len: 0,
        };
        let mut dst = Span {
            buffer: self.target.clone(),
            offset: 0,
            len: 0,
        };
        for region in &self.regions {
            src.offset = region.src_offset;
            dst.offset = region.dst_offset;
            src.len = region.size;
            dst.len = region.size;
            use_(&src, &dst);
        }
    }
}

pub(super) struct Gather {
    last: Option<usize>,
    audit: Option<Audit>,
}

#[derive(Default)]
struct Audit {
    raw_buffers: HashSet<vk::Buffer>,
    raw_rows: usize,
    raw_calls: usize,
    repack_rows: usize,
    repack_calls: usize,
}

impl Gather {
    pub(super) fn begin() -> Self {
        Self {
            last: None,
            audit: platform::frame_trace::event_enabled("nvn_readback_copy_groups")
                .then(Audit::default),
        }
    }

    pub(super) fn read(
        &mut self,
        r: &mut Recorder<'_>,
        src: &PhysicalSlice,
        dst: &Span,
        at: u64,
    ) -> Result<(), Error> {
        let next = r.ops.len();
        let index = self.group(r, &src.span, dst).unwrap_or(next);
        r.attach_at(src, index, true, false, false)?;
        self.push(r, index, &src.span, dst, at);
        if let Some(audit) = &mut self.audit {
            audit.raw_rows += 1;
            if index == next {
                audit.raw_calls += 1;
                audit.raw_buffers.insert(src.span.buffer.handle);
            }
        }
        Ok(())
    }

    pub(super) fn repack(&mut self, r: &mut Recorder<'_>, src: &Span, dst: &Span, at: u64) {
        let next = r.ops.len();
        let index = self.group(r, src, dst).unwrap_or(next);
        self.push(r, index, src, dst, at);
        if let Some(audit) = &mut self.audit {
            audit.repack_rows += 1;
            audit.repack_calls += usize::from(index == next);
        }
    }

    /// Only adjacent same-owner regions share a command. They write disjoint
    /// packed slots, distinct from every readable input allocation.
    fn group(&self, r: &Recorder<'_>, src: &Span, dst: &Span) -> Option<usize> {
        self.last.filter(|&index| {
            if index + 1 != r.ops.len() {
                return false;
            }
            let (source, target) = match &r.ops[index] {
                Op::Copy { src, dst, .. } => (&src.buffer, &dst.buffer),
                Op::CopyRegions(c) if c.regions.len() < REGIONS_PER_COPY => (&c.source, &c.target),
                _ => return false,
            };
            Arc::ptr_eq(source, &src.buffer) && Arc::ptr_eq(target, &dst.buffer)
        })
    }

    fn push(&mut self, r: &mut Recorder<'_>, index: usize, src: &Span, dst: &Span, at: u64) {
        let region = vk::BufferCopy2::default()
            .src_offset(src.offset)
            .dst_offset(dst.offset + at)
            .size(src.len);
        match r.ops.get_mut(index) {
            Some(Op::CopyRegions(group)) => group.regions.push(region),
            Some(op @ Op::Copy { .. }) => {
                let Op::Copy { src, dst, .. } = op else {
                    unreachable!()
                };
                let first = vk::BufferCopy2::default()
                    .src_offset(src.offset)
                    .dst_offset(dst.offset)
                    .size(src.len);
                *op = Op::CopyRegions(CopyRegions {
                    source: src.buffer.clone(),
                    target: dst.buffer.clone(),
                    regions: vec![first, region],
                });
            }
            Some(_) => unreachable!("readback gather appends only to a qualified copy"),
            None => {
                self.last = Some(index);
                r.ops.push(Op::Copy {
                    origin: CopyOrigin::Helper,
                    src: src.clone(),
                    dst: dst.slice(at, src.len),
                });
            }
        }
    }

    pub(super) fn cut(&mut self) {
        self.last = None;
    }

    pub(super) fn accepted(&self, batch: u64) {
        if let Some(audit) = &self.audit
            && audit.raw_rows + audit.repack_rows > 1
        {
            platform::frame_trace::event(
                "nvn_readback_copy_groups",
                format_args!(
                    "batch={batch} raw_rows={} raw_buffers={} raw_copy_calls={} repack_rows={} repack_copy_calls={}",
                    audit.raw_rows,
                    audit.raw_buffers.len(),
                    audit.raw_calls,
                    audit.repack_rows,
                    audit.repack_calls,
                ),
            );
        }
    }
}
