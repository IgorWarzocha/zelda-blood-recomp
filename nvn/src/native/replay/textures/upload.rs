use super::*;
use std::sync::atomic::{AtomicU64, Ordering};

fn observed(astc: bool, linear: bool, converted: bool, size: u64) {
    static COUNTS: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];
    let n = COUNTS[0].fetch_add(1, Ordering::Relaxed) + 1;
    for (i, yes) in [astc, linear, converted, true].into_iter().enumerate() {
        COUNTS[i + 1].fetch_add(u64::from(yes), Ordering::Relaxed);
    }
    COUNTS[5].fetch_add(size, Ordering::Relaxed);
    if n.is_power_of_two() && n <= 65536 {
        let c: [u64; 6] = std::array::from_fn(|i| COUNTS[i].load(Ordering::Relaxed));
        eprintln!(
            "nvn: GPU texture upload subresources={} astc={} linear={} converted={} snapshots={} source_bytes={}",
            c[0], c[1], c[2], c[3], c[4], c[5]
        );
    }
}

impl Executor {
    pub(super) fn upload_texture_storage(
        &mut self,
        serial: u64,
        id: u64,
        desc: layout::TexDesc,
        geometry: layout::Layout,
        extent: v::Extent3D,
        info: layout::FormatInfo,
        astc: bool,
        bytes: Vec<u8>,
    ) -> Result<(), Error> {
        let shadow = self.textures[&serial].shadow.clone();
        if self.textures[&serial].progress.pending() {
            return Err(Error::Unsupported(
                "source upload overtook image canonical completion".into(),
            ));
        }
        if shadow.lock().map_err(|_| Error::Argument)?.bytes == bytes {
            return Ok(());
        }
        if bytes.len() as u64 != geometry.size {
            return Err(Error::Argument);
        }
        let mut transients = Vec::new();
        let result = (|| {
            // Decode the exact canonical snapshot used by the comparisons and
            // source proof below. Reading a live pool instead would defer its
            // publication until submission, potentially decode newer bytes,
            // then acknowledge the older snapshot as uploaded. It also turns
            // texture-only pools into persistent buffer aliases. The existing
            // canonical consumer already materialized any earlier GPU writer;
            // stage those raw tiled bytes, not a second read of live backing.
            // Detiling, format conversion and ASTC decoding stay on the GPU.
            let source = self.id()?;
            self.gpu
                .create_buffer(source, (geometry.size + 3) & !3)
                .map_err(Error::Renderer)?;
            transients.push(source);
            self.gpu
                .upload(source, 0, &bytes)
                .map_err(Error::Renderer)?;
            // One scratch allocation is reused across every mip, layer and
            // aspect. Queue barriers protect it from earlier transfer reads.
            let first = layout::level_geometry(&desc, 0, 0).map_err(texture_error)?;
            let capacity = u64::from(first.row_bytes)
                * u64::from(first.rows)
                * u64::from(first.slices)
                * if info.expand_rgb { 2 } else { 1 };
            let scratch = self.id()?;
            self.gpu
                .create_buffer(scratch, (capacity + 3) & !3)
                .map_err(Error::Renderer)?;
            transients.push(scratch);
            let mut canonical = shadow.lock().map_err(|_| Error::Argument)?;
            for layer in 0..geometry.layers {
                for level in 0..desc.level_count() {
                    let geometry =
                        layout::level_geometry(&desc, level, layer).map_err(texture_error)?;
                    if canonical.bytes.len() == bytes.len() {
                        // A source epoch covers the allocation, not a mip or
                        // layer. Compare the exact tiled texel ranges so a
                        // changed neighbour (or padding) does not detile and
                        // upload every otherwise unchanged subresource.
                        let key = (layer, level, 0, geometry.slices);
                        let texture = self.textures.get_mut(&serial).unwrap();
                        if !texture.coverage.contains_key(&key) {
                            let ranges =
                                layout::retile_ranges(&desc, level, layer, 0..geometry.slices)
                                    .map_err(texture_error)?;
                            texture.coverage.insert(key, ranges.into());
                        }
                        if texture.coverage[&key]
                            .iter()
                            .all(|range| canonical.bytes[range.clone()] == bytes[range.clone()])
                        {
                            continue;
                        }
                    }
                    let extent = v::Extent3D {
                        width: (extent.width >> level).max(1),
                        height: (extent.height >> level).max(1),
                        depth: (extent.depth >> level).max(1),
                    };
                    let aspects: &[v::ImageAspectFlags] = if info.depth && info.stencil {
                        &[v::ImageAspectFlags::DEPTH, v::ImageAspectFlags::STENCIL]
                    } else if info.depth {
                        &[v::ImageAspectFlags::DEPTH]
                    } else if info.stencil {
                        &[v::ImageAspectFlags::STENCIL]
                    } else {
                        &[v::ImageAspectFlags::COLOR]
                    };
                    for &aspect in aspects {
                        let mut p = g::TextureDetile {
                            base: geometry.base,
                            row_bytes: geometry.row_bytes,
                            rows: geometry.rows,
                            slices: geometry.slices,
                            tile_h: geometry.tile_h,
                            tile_d: geometry.tile_d,
                            stride: if desc.is_linear() {
                                layout::linear_stride(&desc).map_err(texture_error)?
                            } else {
                                0
                            },
                            mode: 0,
                            component: 0,
                            alpha: 0,
                            pixel_bytes: info.block.bytes,
                            output_row: geometry.row_bytes,
                        };
                        if info.depth && info.stencil {
                            p.mode = if aspect == v::ImageAspectFlags::STENCIL {
                                4
                            } else if info.conversion == layout::Conversion::Depth24Stencil8ToFloat
                            {
                                2
                            } else {
                                3
                            };
                            p.output_row = geometry.row_bytes / info.block.bytes
                                * if aspect == v::ImageAspectFlags::STENCIL {
                                    1
                                } else {
                                    4
                                };
                        } else if info.conversion == layout::Conversion::Depth24ToFloat {
                            p.mode = 2;
                        } else if info.expand_rgb {
                            p.mode = 1;
                            p.component = info.block.bytes / 3;
                            p.output_row = geometry.row_bytes / 3 * 4;
                            p.alpha = match info.format {
                                v::Format::R8G8B8A8_UNORM => 0xff,
                                v::Format::R8G8B8A8_SNORM => 0x7f,
                                v::Format::R16G16B16A16_UNORM => 0xffff,
                                v::Format::R16G16B16A16_SNORM => 0x7fff,
                                v::Format::R16G16B16A16_SFLOAT => 0x3c00,
                                v::Format::R32G32B32A32_SFLOAT => 1f32.to_bits(),
                                _ => 1,
                            };
                        }
                        self.gpu
                            .detile_texture_buffer(source, 0, bytes.len() as u64, scratch, &p)
                            .map_err(|error| Error::Renderer(error).context(format!(
                                "GPU texture detile serial={serial} level={level} layer={layer} row={} rows={} slices={} allocation={} mode={}",
                                p.row_bytes, p.rows, p.slices, bytes.len(), p.mode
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
                    }
                    observed(
                        astc,
                        desc.is_linear(),
                        info.expand_rgb
                            || info.depth && info.stencil
                            || info.conversion != layout::Conversion::None,
                        u64::from(geometry.row_bytes)
                            * u64::from(geometry.rows)
                            * u64::from(geometry.slices),
                    );
                }
            }
            canonical.bytes = bytes;
            Ok(())
        })();
        for buffer in transients {
            // destroy_buffer defers recycling through physical completion,
            // including an error after commands have already been recorded.
            let retired = self.gpu.destroy_buffer(buffer).map_err(Error::Renderer);
            if result.is_ok() {
                retired?;
            }
        }
        result
    }
}
