//! GPU texture copies consume the same qualified NVN regions as CPU texel APIs.
use super::{BootFault, Call, fault, texture_clear::ClearTexture};
use crate::graphics::guest_memory::{TextureBinding, TextureObjects};
use crate::graphics::native_backend::Preparation as Device;
use nvn::{PhysicalSlice, Recording, Surface, TextureRegion};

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
        device: &mut Device,
        recording: &mut Recording,
        strides: Strides,
    ) -> Result<(), BootFault> {
        match self {
            Self::Clear(clear) => clear.encode(device, recording)?,
            Self::BufferToTexture {
                address,
                binding,
                region,
            }
            | Self::TextureToBuffer {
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
                copy_buffer(
                    device,
                    recording,
                    &buffer,
                    &surface,
                    &regions.regions,
                    regions.row_bytes,
                    regions.image_bytes,
                    matches!(self, Self::BufferToTexture { .. }),
                )?;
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
                device
                    .record(recording, |record| {
                        for (source_region, destination_region) in
                            source_regions.into_iter().zip(destination_regions)
                        {
                            record.copy_texture(
                                &source,
                                source_region,
                                &destination,
                                destination_region,
                            )?;
                        }
                        Ok(())
                    })
                    .map_err(fault)?;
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
    device: &Device,
    recording: &mut Recording,
    buffer: &PhysicalSlice,
    surface: &Surface,
    regions: &[TextureRegion],
    row_bytes: u64,
    image_bytes: u64,
    to_texture: bool,
) -> Result<(), BootFault> {
    device
        .record(recording, |record| {
            for (index, &region) in regions.iter().enumerate() {
                let start = index as u64 * image_bytes;
                let rows = if start == 0 {
                    buffer.clone()
                } else {
                    buffer.slice(start, buffer.size() - start)?
                };
                if to_texture {
                    record.copy_buffer_to_texture(
                        &rows,
                        surface,
                        region,
                        row_bytes,
                        image_bytes,
                    )?;
                } else {
                    record.copy_texture_to_buffer(
                        surface,
                        region,
                        &rows,
                        row_bytes,
                        image_bytes,
                    )?;
                }
            }
            Ok(())
        })
        .map_err(fault)
}
