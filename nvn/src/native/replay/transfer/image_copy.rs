//! Equal-format copies retain resident image owners until a real CPU consumer.
use super::super::{Error, Executor, Runtime};
use crate::native::{texture_layout as layout, virtual_pool::Span};
use crate::record::{AttachedTexture, CopyRegion, CopyTexture, TextureSerial, TextureView};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use vk::graphics::api as v;

fn fallback(bit: u32, reason: &str) -> Result<bool, Error> {
    static REPORTED: AtomicU32 = AtomicU32::new(0);
    if REPORTED.fetch_or(bit, Ordering::Relaxed) & bit == 0 {
        eprintln!("nvn: resident image copy CPU fallback: {reason}");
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
    pub(super) fn resident_texture_copy(
        &mut self,
        runtime: &Runtime,
        copy: &CopyTexture,
    ) -> Result<bool, Error> {
        // Shared CPU metadata validation performs no allocation or detiling.
        runtime.validate_texture_region(copy.src.value(), copy.src_view, copy.src_region)?;
        runtime.validate_texture_region(copy.dst.value(), copy.dst_view, copy.dst_region)?;
        let src = runtime
            .textures
            .get(&copy.src.value())
            .ok_or(Error::Object(copy.src.value()))?;
        let dst = runtime
            .textures
            .get(&copy.dst.value())
            .ok_or(Error::Object(copy.dst.value()))?;
        let info = layout::format_info(src.desc.format)
            .map_err(|e| Error::Unsupported(format!("image copy format: {e:?}")))?;
        // Converted/decoded storage is not a byte-exact native texel copy.
        // Compressed images also need a non-attachment residency preparation.
        if info.expand_rgb
            || info.conversion != layout::Conversion::None
            || info.block.width != 1
            || info.block.height != 1
            || ((src.desc.target == 2 || dst.desc.target == 2) && (info.depth || info.stencil))
        {
            return fallback(1, "converted, compressed or volume depth/stencil storage");
        }
        let size = |desc: &layout::TexDesc| {
            layout::layout(desc)
                .map(|l| l.size)
                .map_err(|e| Error::Unsupported(format!("image copy layout: {e:?}")))
        };
        let source_spans = runtime.gpu_spans(src.storage, size(&src.desc)?)?;
        let destination_spans = runtime.gpu_spans(dst.storage, size(&dst.desc)?)?;
        // Includes distinct texture objects, virtual mappings and CPU aliases.
        // Keep memmove-like self copies on the canonical snapshot path.
        if copy.src == copy.dst
            || source_spans
                .iter()
                .any(|a| destination_spans.iter().any(|b| overlaps(a, b)))
        {
            return fallback(2, "source and destination image allocations alias");
        }
        let (source, src_subresource, src_offset) = copy_view(
            copy.src,
            copy.src_view,
            copy.src_region,
            src.desc.target == 2,
        )?;
        let (destination, dst_subresource, dst_offset) = copy_view(
            copy.dst,
            copy.dst_view,
            copy.dst_region,
            dst.desc.target == 2,
        )?;
        let volume = src.desc.target == 2;
        if volume != (dst.desc.target == 2) {
            return fallback(4, "array/volume dimensionality conversion");
        }
        let (_source_view, _source_format, _source_extent) =
            self.resolve_texture_view(runtime, source, false, true)?;
        let (_destination_view, _destination_format, _destination_extent) =
            self.resolve_texture_view(runtime, destination, false, true)?;
        let aspect = if info.depth {
            v::ImageAspectFlags::DEPTH
                | if info.stencil {
                    v::ImageAspectFlags::STENCIL
                } else {
                    v::ImageAspectFlags::empty()
                }
        } else if info.stencil {
            v::ImageAspectFlags::STENCIL
        } else {
            v::ImageAspectFlags::COLOR
        };
        let region = v::ImageCopy::default()
            .src_subresource(src_subresource.aspect_mask(aspect))
            .dst_subresource(dst_subresource.aspect_mask(aspect))
            .src_offset(src_offset)
            .dst_offset(dst_offset)
            .extent(v::Extent3D {
                width: copy.src_region.width as u32,
                height: copy.src_region.height as u32,
                depth: if volume {
                    copy.src_region.depth as u32
                } else {
                    1
                },
            });
        match self.gpu.copy_texture_image(
            self.textures[&copy.src.value()].id,
            self.textures[&copy.dst.value()].id,
            region,
        ) {
            Ok(()) => (),
            Err(vk::Error::Unsupported) => {
                return fallback(8, "backend image geometry or storage unsupported");
            }
            Err(e) => return Err(Error::Renderer(e)),
        }
        let mut written = destination;
        if volume {
            let view = written.view.as_mut().ok_or(Error::Argument)?;
            view.min_layer = u16::try_from(copy.dst_region.z).map_err(|_| Error::Argument)?;
            view.layers = u16::try_from(copy.dst_region.depth).map_err(|_| Error::Argument)?;
        }
        // Existing exact mip/layer/Z-slice coverage merges untouched guest
        // bytes; leases/readbacks retain ownership through physical completion.
        self.texture_written(runtime, written)?;
        static COPIES: AtomicU64 = AtomicU64::new(0);
        let count = COPIES.fetch_add(1, Ordering::Relaxed) + 1;
        if count.is_power_of_two() && count <= 65536 {
            eprintln!("nvn: resident image copies={count}");
        }
        Ok(true)
    }
}

fn copy_view(
    serial: TextureSerial,
    view: Option<TextureView>,
    region: CopyRegion,
    volume: bool,
) -> Result<(AttachedTexture, v::ImageSubresourceLayers, v::Offset3D), Error> {
    let level = view.filter(|v| v.set_levels).map_or(0, |v| v.base_level);
    let base = view.filter(|v| v.set_layers).map_or(0, |v| v.min_layer);
    let layer = if volume {
        0
    } else {
        u32::from(base)
            .checked_add(region.z as u32)
            .ok_or(Error::Argument)?
    };
    let layers = if volume { 1 } else { region.depth as u32 };
    let selected = TextureView {
        base_level: level,
        levels: 1,
        min_layer: u16::try_from(layer).map_err(|_| Error::Argument)?,
        layers: u16::try_from(layers).map_err(|_| Error::Argument)?,
        format: 0,
        target: 0,
        swizzle: [2, 3, 4, 5],
        depth_stencil_mode: 0,
        set_levels: true,
        set_layers: true,
        set_format: false,
        set_target: false,
        set_swizzle: false,
        set_depth_stencil_mode: false,
    };
    Ok((
        AttachedTexture {
            serial,
            view: Some(selected),
        },
        v::ImageSubresourceLayers::default()
            .mip_level(u32::from(level))
            .base_array_layer(layer)
            .layer_count(layers),
        v::Offset3D {
            x: region.x,
            y: region.y,
            z: if volume { region.z } else { 0 },
        },
    ))
}
