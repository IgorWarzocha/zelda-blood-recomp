//! Native raw image readback returns guest tiled bytes, not CPU scatter work.
use super::*;

impl Executor {
    pub(super) fn record_tiled_image(
        &mut self,
        serial: u64,
        description: layout::TexDesc,
        allocation: u64,
        subresources: &std::collections::BTreeSet<(u32, u32)>,
    ) -> Result<vk::RecordedBufferReadback, Error> {
        let result = self.with_gpu_tiled_image(
            serial,
            description,
            allocation,
            subresources,
            |executor, tiled, _| {
                executor
                    .gpu
                    .record_buffer_readbacks(&[vk::BufferReadback {
                        buffer: tiled,
                        offset: 0,
                        size: allocation,
                    }])
                    .map_err(Error::Renderer)
            },
        );
        if result.is_ok() {
            static WRITES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let n = WRITES.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
            if n.is_power_of_two() && n <= 65536 {
                eprintln!(
                    "nvn: native GPU tiled writebacks={n} serial={serial} allocation={allocation}; CPU canonical coverage/conflict/completion checks retained"
                );
            }
        }
        result
    }

    pub(in crate::native::replay::textures) fn with_gpu_tiled_image<T>(
        &mut self,
        serial: u64,
        description: layout::TexDesc,
        allocation: u64,
        subresources: &std::collections::BTreeSet<(u32, u32)>,
        consume: impl FnOnce(&mut Self, u64, u64) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let id = self.textures[&serial].id;
        let levels = subresources
            .iter()
            .map(|&(layer, level)| {
                let geometry =
                    layout::level_geometry(&description, level, layer).map_err(texture_error)?;
                Ok((layer, level, geometry))
            })
            .collect::<Result<Vec<_>, Error>>()?;
        let capacity = levels
            .iter()
            .map(|(_, _, g)| u64::from(g.row_bytes) * u64::from(g.rows) * u64::from(g.slices))
            .max()
            .ok_or(Error::Argument)?;
        let linear = self.id()?;
        let tiled = self.id()?;
        let mut transients = Vec::new();
        let result = (|| {
            self.gpu
                .create_buffer(linear, (capacity + 3) & !3)
                .map_err(Error::Renderer)?;
            transients.push(linear);
            self.gpu
                .create_buffer(tiled, (allocation + 3) & !3)
                .map_err(Error::Renderer)?;
            transients.push(tiled);
            // Narrow rows can insert bytes into a shared word atomically. The
            // consumer must exclude every padding/unwritten byte.
            self.gpu
                .fill_buffer(tiled, 0, (allocation + 3) & !3, 0)
                .map_err(Error::Renderer)?;
            for (layer, level, geometry) in levels {
                let copy = v::BufferImageCopy::default()
                    .image_subresource(
                        v::ImageSubresourceLayers::default()
                            .aspect_mask(v::ImageAspectFlags::COLOR)
                            .mip_level(level)
                            .base_array_layer(layer)
                            .layer_count(1),
                    )
                    .image_extent(v::Extent3D {
                        width: description.width.checked_shr(level).unwrap_or(0).max(1),
                        height: if matches!(description.target, 0 | 3) {
                            1
                        } else {
                            description.height.checked_shr(level).unwrap_or(0).max(1)
                        },
                        depth: if description.target == 2 {
                            description.depth.checked_shr(level).unwrap_or(0).max(1)
                        } else {
                            1
                        },
                    });
                self.gpu
                    .copy_texture_buffer(id, linear, copy, false)
                    .map_err(Error::Renderer)?;
                self.gpu
                    .retile_texture_buffer(
                        linear,
                        allocation,
                        tiled,
                        &g::TextureDetile {
                            base: geometry.base,
                            row_bytes: geometry.row_bytes,
                            rows: geometry.rows,
                            slices: geometry.slices,
                            tile_h: geometry.tile_h,
                            tile_d: geometry.tile_d,
                            stride: if description.is_linear() {
                                layout::linear_stride(&description).map_err(texture_error)?
                            } else {
                                0
                            },
                            mode: 5,
                            component: 0,
                            alpha: 0,
                            pixel_bytes: geometry.block.bytes,
                            output_row: geometry.row_bytes,
                        },
                    )
                    .map_err(Error::Renderer)?;
            }
            consume(self, tiled, ((capacity + 3) & !3) + ((allocation + 3) & !3))
        })();
        for buffer in transients {
            let retired = self.gpu.destroy_buffer(buffer).map_err(Error::Renderer);
            if result.is_ok() {
                retired?;
            }
        }
        result
    }
}
