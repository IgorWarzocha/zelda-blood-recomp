//! Image/buffer transfers consume resident owners, not canonical CPU texels.
use super::super::{Error, Executor, Range};
use crate::native::DeviceSession;
use crate::native::{texture_layout as layout, virtual_pool::Span};
use crate::record::{AttachedTexture, CopyRegion, TextureSerial, TextureView};
use std::sync::{
    OnceLock,
    atomic::{AtomicU32, AtomicU64, Ordering},
};
use vk::graphics::api as v;
mod immutable;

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

fn observed(to_texture: bool, mode: usize, pieces: usize) {
    // Three actual paths plus total packing pieces, independently by direction.
    // Bounded reports; no GPU timestamps, waits or per-piece logging.
    static COUNTS: [AtomicU64; 8] = [const { AtomicU64::new(0) }; 8];
    let base = usize::from(to_texture) * 4;
    let first = COUNTS[base + mode].fetch_add(1, Ordering::Relaxed) == 0;
    if mode == 2 {
        COUNTS[base + 3].fetch_add(pieces as u64, Ordering::Relaxed);
    }
    let counts: [u64; 4] = std::array::from_fn(|i| COUNTS[base + i].load(Ordering::Relaxed));
    let total = counts[0] + counts[1] + counts[2];
    if first || (total.is_power_of_two() && total <= 65536) {
        eprintln!(
            "nvn: resident transfer {} direct_tight={} direct_pitched={} packed={} pack_pieces={}",
            if to_texture {
                "buffer->image"
            } else {
                "image->buffer"
            },
            counts[0],
            counts[1],
            counts[2],
            counts[3]
        );
    }
}

impl Executor {
    pub(super) fn resident_texture_buffer_copy(
        &mut self,
        runtime: &DeviceSession,
        serial: TextureSerial,
        view: Option<TextureView>,
        region: CopyRegion,
        address: u64,
        to_texture: bool,
    ) -> Result<bool, Error> {
        let mut transients = Vec::new();
        let result = self.resident_texture_buffer_copy_inner(
            runtime,
            serial,
            view,
            region,
            address,
            to_texture,
            &mut transients,
        ).map_err(|error| error.context(format!(
            "resident texture/buffer transfer texture={} buffer={address:#x} to_texture={to_texture} region={region:?} view={view:?} strides={:?}",
            serial.value(), self.active.copy_strides,
        )));
        if !result.as_ref().is_err_and(|error| error.renderer_failure()) {
            for id in transients {
                self.gpu.destroy_buffer(id).map_err(Error::Renderer)?;
            }
        }
        result
    }

    fn resident_texture_buffer_copy_inner(
        &mut self,
        runtime: &DeviceSession,
        serial: TextureSerial,
        view: Option<TextureView>,
        region: CopyRegion,
        address: u64,
        to_texture: bool,
        transients: &mut Vec<u64>,
    ) -> Result<bool, Error> {
        if !enabled() {
            return Ok(false);
        }
        let texture = runtime
            .shared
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
            self.active.copy_strides[0],
            self.active.copy_strides[1],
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
        let allocation = texture.layout;
        let alias_mapping = runtime.pool_catalog()?.mapping_generation();
        let image_spans = texture.spans(runtime, allocation.size)?;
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
        let image = self.memory.images[&serial.value()].id;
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
        let mut prepared_input = if to_texture {
            match self.immutable_texture_source(
                runtime,
                image,
                copy,
                &ranges,
                alias_mapping,
                transients,
            )? {
                immutable::Selection::Copied => {
                    self.resident_texture_written(runtime, prepared, region, volume)?;
                    return Ok(true);
                }
                immutable::Selection::Seed(input) => Some(input),
                immutable::Selection::Unavailable => None,
            }
        } else {
            None
        };
        // Image preparation can submit a prefix. Seed queued CPU sources only
        // afterwards, into the same buffer owner the actual transfer consumes.
        // GPU-produced complements and destination bytes retain normal ownership.
        let mut plans = Vec::new();
        let mut packed_size = 0u64;
        let mut direct_owner = None;
        let mut same_owner = true;
        for &(row_address, size) in &ranges {
            let mut at = 0;
            while at < size {
                let next =
                    runtime.gpu_contiguous(row_address.checked_add(at).ok_or(Error::Argument)?)?;
                let size = next.size.min(size - at);
                if size == 0 {
                    return Err(Error::Argument.context(format!(
                        "transfer mapping made no byte progress row={row_address:#x} consumed={at} next_span_size={} pool={}",
                        next.size, next.serial,
                    )));
                }
                let range = Range {
                    address: row_address + at,
                    size,
                };
                let piece = if to_texture {
                    if let Some(input) = prepared_input.take().filter(|input| {
                        input.range.address == range.address && input.range.size == range.size
                    }) {
                        if input.mapping == runtime.pool_catalog()?.mapping_generation() {
                            self.seed_pool_inputs(runtime, input.binding, input.copies, transients)?
                        } else {
                            self.range_with_queued_inputs(runtime, range, transients)?
                        }
                    } else {
                        self.range_with_queued_inputs(runtime, range, transients)?
                    }
                } else {
                    self.range(runtime, range)?
                };
                if piece.2 != size {
                    return Err(Error::Argument.context(format!(
                        "transfer source admission changed extent address={:#x} expected_bytes={size} actual_binding={piece:?}",
                        range.address,
                    )));
                }
                let displacement = (row_address - address)
                    .checked_add(at)
                    .ok_or(Error::Argument)?;
                let owner = *direct_owner.get_or_insert((piece.0, piece.1, next.storage_size));
                same_owner &=
                    piece.0 == owner.0 && owner.1.checked_add(displacement) == Some(piece.1);
                plans.push((piece, packed_size));
                packed_size = packed_size.checked_add(size).ok_or(Error::Argument)?;
                at += size;
            }
        }
        let bytes = u64::from(info.block.bytes);
        let tight_row = u64::from(region.width as u32) * bytes;
        let rows = u64::from(region.height as u32);
        let slices = u64::from(region.depth as u32);
        let expected = tight_row
            .checked_mul(rows)
            .and_then(|bytes| bytes.checked_mul(slices))
            .ok_or(Error::Argument)?;
        if packed_size != expected {
            return Err(Error::Argument.context(format!(
                "transfer source coverage mismatch planned_bytes={packed_size} texel_bytes={expected} pieces={}",
                plans.len(),
            )));
        }
        let row_pitch = if self.active.copy_strides[0] == 0 {
            tight_row
        } else {
            self.active.copy_strides[0]
        };
        let image_pitch = if self.active.copy_strides[1] == 0 {
            row_pitch.checked_mul(rows).ok_or(Error::Argument)?
        } else {
            self.active.copy_strides[1]
        };
        let footprint = (slices - 1)
            .checked_mul(image_pitch)
            .and_then(|n| {
                (rows - 1)
                    .checked_mul(row_pitch)
                    .and_then(|r| n.checked_add(r))
            })
            .and_then(|n| n.checked_add(tight_row))
            .ok_or(Error::Argument)?;
        let pitch = (row_pitch % bytes == 0)
            .then(|| u32::try_from(row_pitch / bytes).ok())
            .flatten()
            .zip(if slices == 1 {
                Some(region.height as u32)
            } else if image_pitch % row_pitch == 0 {
                u32::try_from(image_pitch / row_pitch).ok()
            } else {
                None
            });
        // Every touched byte must resolve to the same physical owner at its
        // pitched offset. Bounds include the final texel, not trailing padding;
        // holes need not even be mapped and are never consumed or published.
        let direct = direct_owner.filter(|&(_, offset, capacity)| {
            same_owner
                && pitch.is_some()
                && offset % bytes.max(4) == 0
                && offset
                    .checked_add(footprint)
                    .is_some_and(|end| end <= capacity)
        });
        let mode;
        if let Some((buffer, offset, _)) = direct {
            let (row_length, image_height) = pitch.ok_or_else(|| {
                Error::Argument.context("direct transfer selected without representable pitch")
            })?;
            mode = usize::from(
                row_pitch != tight_row || (slices > 1 && image_pitch != row_pitch * rows),
            );
            self.gpu
                .copy_texture_buffer(
                    image,
                    buffer,
                    copy.buffer_offset(offset)
                        .buffer_row_length(row_length)
                        .buffer_image_height(image_height),
                    to_texture,
                )
                .map_err(Error::Renderer)?;
        } else {
            mode = 2;
            let scratch = self.id()?;
            self.gpu
                .create_buffer(scratch, packed_size)
                .map_err(Error::Renderer)?;
            let result: Result<(), Error> = (|| {
                let pieces: Vec<_> = plans
                    .iter()
                    .map(|&((buffer, offset, size), packed)| (buffer, offset, packed, size))
                    .collect();
                if to_texture {
                    self.gpu
                        .copy_buffer_pack(scratch, &pieces, true)
                        .map_err(Error::Renderer)?;
                }
                self.gpu
                    .copy_texture_buffer(image, scratch, copy, to_texture)
                    .map_err(Error::Renderer)?;
                if !to_texture {
                    self.gpu
                        .copy_buffer_pack(scratch, &pieces, false)
                        .map_err(Error::Renderer)?;
                }
                Ok(())
            })();
            // destroy_buffer retires through actual physical completion, not
            // the end of this replay loan or just driver submission.
            let retired = self.gpu.destroy_buffer(scratch).map_err(Error::Renderer);
            result?;
            retired?;
        }
        let pieces = plans.len();
        if to_texture {
            self.resident_texture_written(runtime, prepared, region, volume)?;
        } else {
            let writes: Vec<_> = plans.into_iter().map(|(piece, _)| piece).collect();
            self.record_buffer_writes(runtime, &writes)?;
        }
        observed(to_texture, mode, pieces);
        Ok(true)
    }

    fn resident_texture_written(
        &mut self,
        runtime: &DeviceSession,
        mut written: AttachedTexture,
        region: CopyRegion,
        volume: bool,
    ) -> Result<(), Error> {
        if volume {
            let mut selected = written.view.ok_or(Error::Argument)?;
            selected.min_layer = u16::try_from(region.z).map_err(|_| Error::Argument)?;
            selected.layers = u16::try_from(region.depth).map_err(|_| Error::Argument)?;
            written.view = Some(selected);
        }
        // Partial XY copies retain the existing full-slice comparison witness
        // and canonical merge; direct immutable sources do not widen the write.
        self.texture_written(runtime, written)
    }
}
