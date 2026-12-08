//! GPU texture copies consume the same qualified NVN regions as CPU texel APIs.
use super::{BootFault, Call, fault, texture_clear::ClearTexture};
use crate::graphics::guest_memory::{aliases, TextureBinding, TextureObjects};
use nvn::Preparation as Device;
use nvn::{PhysicalSlice, Surface, TextureRegion, direct::DirectRecorder};

#[derive(Clone, Copy, Default, Eq, Hash, PartialEq)]
pub(super) struct Strides {
    pub row: Option<u64>,
    pub image: Option<u64>,
}

impl Strides {
    pub fn merge(&mut self, other: Self) {
        self.row = other.row.or(self.row);
        self.image = other.image.or(self.image);
    }
}

pub(super) enum Transfer {
    Clear(ClearTexture),
    BufferToTexture {
        address: u64,
        binding: TextureBinding,
        region: [u8; 24],
    },
    TextureToBuffer {
        binding: TextureBinding,
        region: [u8; 24],
        address: u64,
    },
    TextureToTexture {
        source: TextureBinding,
        source_region: [u8; 24],
        destination: TextureBinding,
        destination_region: [u8; 24],
    },
}

impl Transfer {
    pub fn decode(
        textures: &TextureObjects,
        call: &Call<'_>,
        name: &str,
    ) -> Result<Option<Self>, BootFault> {
        let x = call.cpu.x;
        let decode = |texture, view, region| {
            let binding = textures.texture(texture, view)?;
            let region = call.read_array(region)?;
            Ok::<_, BootFault>((binding, region))
        };
        Ok(Some(match name {
            "nvnCommandBufferClearTexture"
            | "nvnCommandBufferClearTexturei"
            | "nvnCommandBufferClearTextureui" => {
                Self::Clear(ClearTexture::decode(textures, call, name)?)
            }
            "nvnCommandBufferCopyBufferToTexture" => {
                flags(x[5])?;
                let (binding, region) = decode(x[2], x[3], x[4])?;
                Self::BufferToTexture {
                    address: x[1],
                    binding,
                    region,
                }
            }
            "nvnCommandBufferCopyTextureToBuffer" => {
                flags(x[5])?;
                let (binding, region) = decode(x[1], x[2], x[3])?;
                Self::TextureToBuffer {
                    binding,
                    region,
                    address: x[4],
                }
            }
            "nvnCommandBufferCopyTextureToTexture" => {
                flags(x[7])?;
                let (source, source_region) = decode(x[1], x[2], x[3])?;
                let (destination, destination_region) = decode(x[4], x[5], x[6])?;
                Self::TextureToTexture {
                    source,
                    source_region,
                    destination,
                    destination_region,
                }
            }
            _ => return Ok(None),
        }))
    }

    pub fn needs_strides(&self) -> bool {
        matches!(
            self,
            Self::TextureToBuffer { .. } | Self::BufferToTexture { .. }
        )
    }

    pub fn encode(
        &self,
        device: &Device,
        resources: &crate::graphics::guest_memory::Resources,
        recorder: &mut DirectRecorder<'_>,
        strides: Strides,
    ) -> Result<(), BootFault> {
        let aliases = resources.aliases();
        match self {
            Self::Clear(clear) => clear.encode(device, aliases, recorder)?,
            Self::BufferToTexture {
                address,
                binding,
                region,
            } => {
                let regions = binding.copy_regions(
                    region,
                    strides.row.unwrap_or_default(),
                    strides.image.unwrap_or_default(),
                )?;
                let buffer = device
                    .binding(*address, regions.span_bytes)
                    .map_err(fault)?;
                if let Some((pool, range)) =
                    resources.pool_range_for_address(*address, regions.span_bytes)
                {
                    aliases.sync_pool_range_to_raw(recorder, pool, range)?;
                }
                let surface = binding.surface_prepared(device)?;
                aliases.prepare_image_use(recorder, &surface, false)?;
                copy_buffer(
                    recorder,
                    &buffer,
                    &surface,
                    &regions.regions,
                    regions.row_bytes,
                    regions.image_bytes,
                    true,
                )?;
                aliases.note_image_write(&surface);
            }
            Self::TextureToBuffer {
                address,
                binding,
                region,
            } => {
                let regions = binding.copy_regions(
                    region,
                    strides.row.unwrap_or_default(),
                    strides.image.unwrap_or_default(),
                )?;
                let buffer = device
                    .binding(*address, regions.span_bytes)
                    .map_err(fault)?;
                let surface = binding.surface_prepared(device)?;
                aliases.prepare_image_use(recorder, &surface, false)?;
                copy_buffer(
                    recorder,
                    &buffer,
                    &surface,
                    &regions.regions,
                    regions.row_bytes,
                    regions.image_bytes,
                    false,
                )?;
                if let Some((pool, range)) =
                    resources.pool_range_for_address(*address, regions.span_bytes)
                {
                    aliases.mark_raw_write(pool, range);
                }
            }
            Self::TextureToTexture {
                source,
                source_region,
                destination,
                destination_region,
            } => {
                let source_regions = source.copy_regions(source_region, 0, 0)?.regions;
                let destination_regions =
                    destination.copy_regions(destination_region, 0, 0)?.regions;
                if source_regions.len() != destination_regions.len() {
                    return Err(fault(
                        "NVN texture copy uses incompatible source and destination regions",
                    ));
                }
                let source = source.surface_prepared(device)?;
                let destination = destination.surface_prepared(device)?;
                aliases.prepare_image_use(recorder, &source, false)?;
                aliases.prepare_image_use(recorder, &destination, false)?;
                for (source_region, destination_region) in
                    source_regions.into_iter().zip(destination_regions)
                {
                    recorder
                        .copy_texture(&source, source_region, &destination, destination_region)
                        .map_err(fault)?;
                }
                aliases.note_image_write(&destination);
            }
        }
        Ok(())
    }
}

fn flags(bits: u64) -> Result<(), BootFault> {
    // Engine-selection does not alter the copied values. Filtering and
    // mirroring do, and cannot be implemented with an unfiltered Vulkan copy.
    if bits as u32 & !2 != 0 {
        return Err(fault((
            "NVN texture transfer requires filtering or mirroring",
            bits,
        )));
    }
    Ok(())
}

fn copy_buffer(
    recorder: &mut DirectRecorder<'_>,
    buffer: &PhysicalSlice,
    surface: &Surface,
    regions: &[TextureRegion],
    row_bytes: u64,
    image_bytes: u64,
    to_texture: bool,
) -> Result<(), BootFault> {
    for (index, &region) in regions.iter().enumerate() {
        let start = index as u64 * image_bytes;
        let rows = if start == 0 {
            buffer.clone()
        } else {
            buffer
                .slice(start, buffer.size() - start)
                .map_err(fault)?
        };
        if to_texture {
            recorder
                .copy_buffer_to_texture(&rows, surface, region, row_bytes, image_bytes)
                .map_err(fault)?;
        } else {
            recorder
                .copy_texture_to_buffer(surface, region, &rows, row_bytes, image_bytes)
                .map_err(fault)?;
        }
    }
    Ok(())
}
