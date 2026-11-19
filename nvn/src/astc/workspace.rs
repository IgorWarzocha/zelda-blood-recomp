//! One bounded scratch owner per native device; sealed lists retain it.
use super::plan::{BLOCK_BYTES, PIXEL_BYTES};
use crate::{
    Error,
    allocation::{Buffer, Span},
    context::Context,
};
use ash::vk;
use native_vk::graphics::{ASTC_TABLES, AstcBinding, AstcPipeline, create_astc_pipeline};
use std::sync::{Arc, Mutex, Weak};

pub(super) struct Workspace {
    pub scratch_set: AstcBinding,
    pub pipeline: AstcPipeline,
    pub pixels: Arc<Buffer>,
    pub blocks: Arc<Buffer>,
    tables: Arc<Buffer>,
    direct: Mutex<Weak<Direct>>,
}

pub(super) enum Source {
    Staged,
    Direct(Arc<Direct>),
}

pub(super) struct Direct {
    pub binding: AstcBinding,
    buffer: Arc<Buffer>,
    pub offset: u64,
    range: u64,
}

fn buffer(b: &Buffer) -> vk::DescriptorBufferInfo {
    vk::DescriptorBufferInfo::default()
        .buffer(b.handle)
        .range(b.size)
}

impl Workspace {
    pub fn new(ctx: &Arc<Context>) -> Result<Self, Error> {
        let pipeline = unsafe { create_astc_pipeline(&ctx.vk) }?;
        let tables = Buffer::upload(ctx, &ASTC_TABLES)?;
        let pixels = Buffer::new(ctx, PIXEL_BYTES, false)?;
        let blocks = Buffer::new(ctx, BLOCK_BYTES, false)?;
        let scratch_set =
            unsafe { pipeline.binding(&[buffer(&blocks), buffer(&pixels), buffer(&tables)]) }?;
        Ok(Self {
            scratch_set,
            pipeline,
            pixels,
            blocks,
            tables,
            direct: Mutex::default(),
        })
    }

    pub fn source(&self, source: &Span) -> Result<Source, Error> {
        let limits = &source.buffer.ctx.caps.limits;
        if source.offset % 16 != 0 {
            return Ok(Source::Staged);
        }
        let max_range = u64::from(limits.max_storage_buffer_range);
        let align = limits.min_storage_buffer_offset_alignment.max(16);
        let offset = if source.buffer.size <= max_range {
            0
        } else {
            source.offset / align * align
        };
        let range = (source.buffer.size - offset).min(max_range);
        if source.offset - offset + source.len > range {
            return Ok(Source::Staged);
        }
        let mut slot = self
            .direct
            .lock()
            .map_err(|_| Error::Invalid("ASTC binding cache poisoned"))?;
        if let Some(existing) = slot.upgrade().filter(|b| {
            Arc::ptr_eq(&source.buffer, &b.buffer) && b.offset == offset && b.range == range
        }) {
            return Ok(Source::Direct(existing));
        }
        let binding = unsafe {
            self.pipeline.binding(&[
                buffer(&source.buffer).offset(offset).range(range),
                buffer(&self.pixels),
                buffer(&self.tables),
            ])
        }?;
        let direct = Arc::new(Direct {
            binding,
            buffer: source.buffer.clone(),
            offset,
            range,
        });
        // Cache reuse does not pin retired upload arena pages.
        *slot = Arc::downgrade(&direct);
        Ok(Source::Direct(direct))
    }
}
