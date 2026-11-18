//! Native raw image readback returns guest tiled bytes, not CPU scatter work.
use super::*;
mod direct;

type Level = (u32, u32, layout::LevelGeometry);

fn levels(
    description: layout::TexDesc,
    allocation: layout::Layout,
    subresources: &std::collections::BTreeSet<(u32, u32)>,
) -> Result<Vec<Level>, Error> {
    subresources
        .iter()
        .map(|&(layer, level)| {
            let geometry = allocation
                .level_geometry(&description, level, layer)
                .map_err(texture_error)?;
            Ok((layer, level, geometry))
        })
        .collect()
}

fn linear_capacity(levels: &[Level]) -> Result<u64, Error> {
    levels
        .iter()
        .map(|(_, _, g)| u64::from(g.row_bytes) * u64::from(g.rows) * u64::from(g.slices))
        .max()
        .ok_or(Error::Argument)
}

fn parameters(
    description: layout::TexDesc,
    geometry: &layout::LevelGeometry,
) -> Result<g::TextureDetile, Error> {
    Ok(g::TextureDetile {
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
    })
}

impl Executor {
    pub(super) fn record_tiled_image(
        &mut self,
        serial: u64,
        description: layout::TexDesc,
        allocation: layout::Layout,
        subresources: &std::collections::BTreeSet<(u32, u32)>,
    ) -> Result<vk::RecordedBufferReadback, Error> {
        let result = self.with_gpu_tiled_image(
            serial,
            description,
            allocation,
            subresources,
            |executor, tiled| {
                executor
                    .gpu
                    .record_buffer_readbacks(&[vk::BufferReadback {
                        buffer: tiled,
                        offset: 0,
                        size: allocation.size,
                    }])
                    .map_err(Error::Renderer)
            },
        );
        if result.is_ok() {
            static WRITES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let n = WRITES.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
            if n.is_power_of_two() && n <= 65536 {
                eprintln!(
                    "nvn: native GPU tiled writebacks={n} serial={serial} allocation={}; CPU canonical coverage/conflict/completion checks retained",
                    allocation.size
                );
            }
        }
        result
    }

    pub(in crate::native::replay::textures) fn with_gpu_tiled_image<T>(
        &mut self,
        serial: u64,
        description: layout::TexDesc,
        allocation: layout::Layout,
        subresources: &std::collections::BTreeSet<(u32, u32)>,
        consume: impl FnOnce(&mut Self, u64) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let id = self.textures[&serial].id;
        let levels = levels(description, allocation, subresources)?;
        let allocation = allocation.size;
        let capacity = linear_capacity(&levels)?;
        let workspace = self.tiled_image_workspace((capacity + 3) & !3, (allocation + 3) & !3)?;
        let (linear, tiled) = (workspace.linear, workspace.tiled.ok_or(Error::Argument)?);
        let result = (|| {
            // Narrow rows can insert bytes into a shared word atomically. The
            // consumer must exclude every padding/unwritten byte.
            self.gpu
                .fill_buffer(tiled, 0, (allocation + 3) & !3, 0)
                .map_err(Error::Renderer)?;
            for (layer, level, geometry) in levels {
                self.copy_image_level_to_buffer(id, linear, description, layer, level)?;
                self.gpu
                    .retile_texture_buffer(
                        linear,
                        allocation,
                        tiled,
                        &parameters(description, &geometry)?,
                    )
                    .map_err(Error::Renderer)?;
            }
            // Both consumers capture the output here through the ordinary
            // range ledger: a pool scatter or a private readback staging copy.
            // No caller retains mutable workspace bytes beyond this callback.
            consume(self, tiled)
        })();
        let retired = self.finish_tiled_image_workspace(workspace);
        if result.is_ok() {
            retired?;
        }
        result
    }

    fn copy_image_level_to_buffer(
        &mut self,
        image: u64,
        linear: u64,
        description: layout::TexDesc,
        layer: u32,
        level: u32,
    ) -> Result<(), Error> {
        let info = layout::format_info(description.format).map_err(texture_error)?;
        let aspect = raw_tiled_aspect(description, info).ok_or_else(|| {
            Error::Unsupported("native tiled copy requires one raw guest-compatible aspect".into())
        })?;
        let copy = v::BufferImageCopy::default()
            .image_subresource(
                v::ImageSubresourceLayers::default()
                    .aspect_mask(aspect)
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
            .copy_texture_buffer(image, linear, copy, false)
            .map_err(Error::Renderer)
    }
}
