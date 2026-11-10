//! Image/buffer transfers consume resident owners, not canonical CPU texels.
use super::super::{Error, Executor, Range, Runtime};
use crate::native::{texture_layout as layout, virtual_pool::Span};
use crate::record::{AttachedTexture, CopyRegion, TextureSerial, TextureView};
use std::sync::{
    OnceLock,
    atomic::{AtomicU32, Ordering},
};
use vk::graphics::api as v;

fn enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        let enabled = std::env::var("ZELDA_EXPERIMENT_RESIDENT_TEXTURE_TRANSFER")
            .is_ok_and(|value| value == "1");
        if enabled {
            eprintln!("nvn: EXPERIMENT resident texture/buffer transfers: queue-ordered GPU owners; canonical visibility remains at existing CPU/release boundaries, including the selected texture fence policy");
        }
        enabled
    })
}

fn fallback(reason: u32, message: &str) -> Result<bool, Error> {
    static REPORTED: AtomicU32 = AtomicU32::new(0);
    if REPORTED.fetch_or(reason, Ordering::Relaxed) & reason == 0 {
        eprintln!("nvn: resident texture/buffer transfer CPU fallback: {message}");
    }
    Ok(false)
}

fn overlaps(a: &Span, b: &Span) -> bool {
    let intersects =
        |x: u64, n: u64, y: u64, m: u64| x < y.saturating_add(m) && y < x.saturating_add(n);
    (a.serial == b.serial && intersects(a.offset, a.size, b.offset, b.size))
        || a.cpu_address
            .zip(b.cpu_address)
            .is_some_and(|(x, y)| intersects(x, a.size, y, b.size))
}

impl Executor {
    pub(super) fn resident_texture_buffer_copy(
        &mut self,
        runtime: &Runtime,
        serial: TextureSerial,
        view: Option<TextureView>,
        region: CopyRegion,
        address: u64,
        to_texture: bool,
    ) -> Result<bool, Error> {
        if !enabled() {
            return Ok(false);
        }
        let texture = runtime
            .textures
            .get(&serial.value())
            .ok_or(Error::Object(serial.value()))?;
        let desc = texture.desc;
        // Validate with the CPU path's metadata, without allocating or detiling.
        let ranges = runtime.texture_copy_buffer_ranges(
            serial.value(),
            view,
            region,
            address,
            self.copy_strides[0],
            self.copy_strides[1],
        )?;
        let info = layout::format_info(desc.format)
            .map_err(|e| Error::Unsupported(format!("resident transfer format: {e:?}")))?;
        if info.depth
            || info.stencil
            || info.expand_rgb
            || info.conversion != layout::Conversion::None
            || info.block.width != 1
            || info.block.height != 1
        {
            return fallback(1, "converted, compressed or depth/stencil storage");
        }
        let allocation = layout::layout(&desc)
            .map_err(|e| Error::Unsupported(format!("resident transfer layout: {e:?}")))?;
        let image_spans = runtime.gpu_spans(texture.storage, allocation.size)?;
        // A linear buffer alias of this very tiled image cannot be treated as
        // an independent owner, even when the logical copy region is disjoint.
        let mut buffer_spans = Vec::new();
        for &(address, size) in &ranges {
            buffer_spans.extend(runtime.gpu_spans(address, size)?);
        }
        if buffer_spans
            .iter()
            .any(|a| image_spans.iter().any(|b| overlaps(a, b)))
        {
            return fallback(2, "image and linear buffer alias the same backing");
        }
        if to_texture {
            runtime.pending_texture_write(serial.value())?;
        } else {
            runtime.pending_gpu_spans(&buffer_spans)?;
        }
        // Preflight every mapping before the semantic operation. range() keeps
        // same-owner GPU writes resident, but materializes incompatible image
        // or canonical buffer aliases at their actual consumer boundary.
        let mut plans = Vec::new();
        let mut packed_size = 0u64;
        for &(address, size) in &ranges {
            let mut at = 0;
            while at < size {
                let next =
                    runtime.gpu_contiguous(address.checked_add(at).ok_or(Error::Argument)?)?;
                let size = next.size.min(size - at);
                if size == 0 {
                    return Err(Error::Argument);
                }
                let piece = self.range(
                    runtime,
                    Range {
                        address: address + at,
                        size,
                    },
                )?;
                plans.push((piece, packed_size));
                packed_size = packed_size.checked_add(size).ok_or(Error::Argument)?;
                at += size;
            }
        }
        let level = view
            .filter(|v| v.set_levels)
            .map_or(0, |v| u32::from(v.base_level));
        let base_layer = view
            .filter(|v| v.set_layers)
            .map_or(0, |v| u32::from(v.min_layer));
        let volume = desc.target == 2;
        let layer = if volume {
            0
        } else {
            base_layer + region.z as u32
        };
        let layers = if volume { 1 } else { region.depth as u32 };
        // Resolve an ordinary, legal view to prepare image residency. The copy
        // uses the underlying image, so a volume does not need an invented
        // multi-slice attachment view. Write coverage is selected separately.
        let mut selected = view.unwrap_or(TextureView {
            base_level: 0,
            levels: 1,
            min_layer: 0,
            layers: 1,
            format: 0,
            target: 0,
            swizzle: [2, 3, 4, 5],
            depth_stencil_mode: 0,
            set_levels: false,
            set_layers: false,
            set_format: false,
            set_target: false,
            set_swizzle: false,
            set_depth_stencil_mode: false,
        });
        selected.base_level = u8::try_from(level).map_err(|_| Error::Argument)?;
        selected.levels = 1;
        selected.set_levels = true;
        selected.min_layer = u16::try_from(layer).map_err(|_| Error::Argument)?;
        selected.layers = u16::try_from(layers).map_err(|_| Error::Argument)?;
        selected.set_layers = true;
        // Copy geometry follows the texture target, not a sampling-view target.
        selected.set_target = false;
        let prepared = AttachedTexture {
            serial,
            view: Some(selected),
        };
        let _ = self.resolve_texture_view(runtime, prepared, false, true)?;
        let image = self.textures[&serial.value()].id;
        let copy = v::BufferImageCopy::default()
            .image_subresource(
                v::ImageSubresourceLayers::default()
                    .aspect_mask(v::ImageAspectFlags::COLOR)
                    .mip_level(level)
                    .base_array_layer(layer)
                    .layer_count(layers),
            )
            .image_offset(v::Offset3D {
                x: region.x,
                y: region.y,
                z: if volume { region.z } else { 0 },
            })
            .image_extent(v::Extent3D {
                width: region.width as u32,
                height: region.height as u32,
                depth: if volume { region.depth as u32 } else { 1 },
            });
        // Tight contiguous transfers are a single native image/buffer command.
        // Only fragmented, unaligned or strided buffers need a GPU-only pack.
        let direct = plans
            .first()
            .filter(|(piece, _)| {
                plans.len() == 1 && piece.1 % u64::from(info.block.bytes.max(4)) == 0
            })
            .map(|(piece, _)| *piece);
        if let Some((buffer, offset, _)) = direct {
            self.gpu
                .copy_texture_buffer(image, buffer, copy.buffer_offset(offset), to_texture)
                .map_err(Error::Renderer)?;
        } else {
            let scratch = self.id()?;
            self.gpu
                .create_buffer(scratch, packed_size)
                .map_err(Error::Renderer)?;
            let result: Result<(), Error> = (|| {
                if to_texture {
                    for &((buffer, offset, size), packed) in &plans {
                        self.gpu
                            .copy_buffer(buffer, offset, scratch, packed, size)
                            .map_err(Error::Renderer)?;
                    }
                }
                self.gpu
                    .copy_texture_buffer(image, scratch, copy, to_texture)
                    .map_err(Error::Renderer)?;
                if !to_texture {
                    for &((buffer, offset, size), packed) in &plans {
                        self.gpu
                            .copy_buffer(scratch, packed, buffer, offset, size)
                            .map_err(Error::Renderer)?;
                    }
                }
                Ok(())
            })();
            // destroy_buffer retires through actual physical completion, not
            // the end of this replay loan or just driver submission.
            let retired = self.gpu.destroy_buffer(scratch).map_err(Error::Renderer);
            result?;
            retired?;
        }
        if to_texture {
            let mut written = prepared;
            if volume {
                let view = written.view.as_mut().unwrap();
                view.min_layer = u16::try_from(region.z).map_err(|_| Error::Argument)?;
                view.layers = u16::try_from(region.depth).map_err(|_| Error::Argument)?;
            }
            // Partial XY copies preserve the existing image. Existing writeback
            // coverage snapshots complete affected slices and merges untouched
            // guest bytes, without making the transfer itself a CPU roundtrip.
            self.texture_written(runtime, written)?;
        } else {
            let writes: Vec<_> = plans.into_iter().map(|(piece, _)| piece).collect();
            self.record_buffer_writes(runtime, &writes)?;
        }
        static ACTIVE: std::sync::Once = std::sync::Once::new();
        ACTIVE.call_once(|| eprintln!("nvn: resident texture/buffer transfer active (native GPU copy; strided holes preserved)"));
        Ok(true)
    }
}
