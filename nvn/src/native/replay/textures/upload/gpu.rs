//! Native buffer storage feeds detiling directly, never a reconstructed CPU Arc.
use super::*;

/// The caller holds the same pool's queued GPU version and source lease.
/// `offset` is the allocation base in the pool, not a per-mip byte address.
#[derive(Clone, Copy)]
pub(in crate::native::replay) struct GpuSourceData {
    pub buffer: u64,
    pub offset: u64,
    pub size: u64,
}

impl Executor {
    /// Record the selected resident version into native images. Ownership,
    /// CPU guards and source/canonical generations remain with the caller.
    /// A recording error is fatal to this operation, not a retryable CPU fallback.
    pub(in crate::native::replay) fn upload_gpu_texture_storage(
        &mut self,
        serial: u64,
        id: u64,
        desc: layout::TexDesc,
        allocation: layout::Layout,
        extent: v::Extent3D,
        info: layout::FormatInfo,
        astc: bool,
        source: GpuSourceData,
    ) -> Result<(), Error> {
        if desc.samples > 1 || source.size != allocation.size {
            return Err(Error::Unsupported("resident texture storage shape".into()));
        }
        source
            .offset
            .checked_add(source.size)
            .ok_or(Error::Argument)?;
        let mut parts = Vec::new();
        let mut capacity = 0;
        for layer in 0..allocation.layers {
            for level in 0..desc.level_count() {
                let geometry = allocation
                    .level_geometry(&desc, level, layer)
                    .map_err(texture_error)?;
                let extent = v::Extent3D {
                    width: (extent.width >> level).max(1),
                    height: (extent.height >> level).max(1),
                    depth: (extent.depth >> level).max(1),
                };
                for &aspect in plan::aspects(info) {
                    let p = plan::parameters(desc, geometry, info, aspect)?;
                    let bytes = u64::from(p.output_row)
                        .checked_mul(u64::from(p.rows))
                        .and_then(|bytes| bytes.checked_mul(u64::from(p.slices)))
                        .and_then(|bytes| bytes.checked_add(3))
                        .map(|bytes| bytes & !3)
                        .ok_or(Error::Argument)?;
                    capacity = capacity.max(bytes);
                    parts.push(plan::Part {
                        layer,
                        level,
                        extent,
                        aspect,
                        detile: p,
                    });
                }
            }
        }
        let scratch = self.texture_upload_scratch(capacity)?;
        for part in parts {
            self.upload_texture_part(serial, id, desc, info, astc, source, scratch, &part)?;
        }
        super::trace_feed(serial, id, "device-buffer", source.size, source.size, 0);
        Ok(())
    }

    pub(super) fn upload_texture_part(
        &mut self,
        serial: u64,
        id: u64,
        desc: layout::TexDesc,
        info: layout::FormatInfo,
        astc: bool,
        source: GpuSourceData,
        scratch: u64,
        part: &plan::Part,
    ) -> Result<(), Error> {
        let p = &part.detile;
        let (level, layer, extent, aspect) = (part.level, part.layer, part.extent, part.aspect);
        self.gpu
            .detile_texture_buffer(source.buffer, source.offset, source.size, scratch, p)
            .map_err(|error| Error::Renderer(error).context(format!(
                "GPU texture detile serial={serial} level={level} layer={layer} row={} rows={} slices={} allocation={} source_offset={} mode={}",
                p.row_bytes, p.rows, p.slices, source.size, source.offset, p.mode
            )))?;
        if astc {
            self.gpu
                .upload_astc_texture_buffer(
                    id,
                    [info.block.width, info.block.height],
                    desc.format >= 0x87,
                    &[g::TextureUpload {
                        level,
                        layer,
                        offset: v::Offset3D::default(),
                        extent,
                        bytes: &[],
                    }],
                    scratch,
                    0,
                )
                .map_err(Error::Renderer)?;
        } else {
            let copy = v::BufferImageCopy::default()
                .image_subresource(
                    v::ImageSubresourceLayers::default()
                        .aspect_mask(aspect)
                        .mip_level(level)
                        .base_array_layer(layer)
                        .layer_count(1),
                )
                .image_extent(extent);
            self.gpu
                .copy_texture_buffer(id, scratch, copy, true)
                .map_err(Error::Renderer)?;
        }
        Ok(())
    }
}
