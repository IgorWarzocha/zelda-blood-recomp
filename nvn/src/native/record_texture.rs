use super::{Error, Runtime};
use crate::record::*;

impl Runtime {
    pub(super) fn record_texture(&self, name: &str, x: &[u64; 32]) -> Result<Option<Body>, Error> {
        match name {
            "nvnCommandBufferBindShadingRateImage" => {
                Ok(Some(Body::BindVrsImage(BindShadingRateImage {
                    texture: TextureSerial::new(if x[1] == 0 {
                        0
                    } else {
                        self.texture_serial(x[1])?
                    }),
                    view: self.read_view(x[2])?,
                })))
            }
            "nvnCommandBufferShadingRateImagePalette" => {
                let index = u32::try_from(x[1]).map_err(|_| Error::Argument)?;
                if index >= 16 || (x[3] != 0 && x[2] > 16) {
                    return Err(Error::Argument);
                }
                let mut packed = 0x5555_5555_5555_5555;
                if x[3] != 0 {
                    let bytes = self.read(x[3], x[2] as usize * 4)?;
                    for (i, entry) in bytes.chunks_exact(4).enumerate() {
                        let rate = u32::from_le_bytes(entry.try_into().unwrap());
                        if rate > 11 {
                            return Err(Error::Argument);
                        }
                        packed = (packed & !(15u64 << (i * 4))) | (u64::from(rate) << (i * 4));
                    }
                }
                Ok(Some(Body::VrsPalette(ShadingRatePalette {
                    packed,
                    index,
                    enabled: x[3] != 0,
                })))
            }
            "nvnCommandBufferSetShadingRatePaletteMode" => {
                Ok(Some(Body::VrsMode(Flag { enabled: x[1] == 1 })))
            }
            "nvnCommandBufferSetRenderTargets" => {
                let count = usize::try_from(x[1] as i32)
                    .ok()
                    .filter(|&n| n <= 8)
                    .ok_or(Error::Argument)?;
                let addresses = if x[2] == 0 {
                    vec![0; count * 8]
                } else {
                    self.read(x[2], count * 8)?
                };
                let views = if x[3] == 0 {
                    vec![0; count * 8]
                } else {
                    self.read(x[3], count * 8)?
                };
                let mut color = [None; 8];
                for index in 0..count {
                    let address = super::memory::u64_at(&addresses, index * 8);
                    if address != 0 {
                        color[index] = Some(AttachedTexture {
                            serial: TextureSerial::new(self.texture_serial(address)?),
                            view: self.read_view(super::memory::u64_at(&views, index * 8))?,
                        });
                    }
                }
                let depth = if x[4] == 0 {
                    None
                } else {
                    Some(AttachedTexture {
                        serial: TextureSerial::new(self.texture_serial(x[4])?),
                        view: self.read_view(x[5])?,
                    })
                };
                Ok(Some(Body::SetRt(SetRenderTargets {
                    count: count as i32,
                    color,
                    depth,
                })))
            }
            "nvnCommandBufferSetTexturePool" | "nvnCommandBufferSetSamplerPool" => {
                let record = SetPool {
                    pool: self.descriptor_pool(x[1])?,
                };
                Ok(Some(if name.ends_with("TexturePool") {
                    Body::SetTexPool(record)
                } else {
                    Body::SetSampPool(record)
                }))
            }
            "nvnCommandBufferBindTexture"
            | "nvnCommandBufferBindImage"
            | "nvnCommandBufferBindSeparateTexture"
            | "nvnCommandBufferBindSeparateSampler" => {
                let mut handles = [0; 32];
                handles[0] = x[3];
                let record = BindHandles {
                    stage: x[1] as i32,
                    first: x[2] as i32,
                    count: 1,
                    handles: Operand::Immediate(handles),
                };
                Ok(Some(if name.ends_with("Image") {
                    Body::BindImg(record)
                } else if name.ends_with("Sampler") {
                    Body::BindSamp(record)
                } else {
                    Body::BindTex(record)
                }))
            }
            "nvnCommandBufferBindTextures"
            | "nvnCommandBufferBindImages"
            | "nvnCommandBufferBindSeparateTextures"
            | "nvnCommandBufferBindSeparateSamplers"
            | "nvnCommandBufferBindTexturesDeferred"
            | "nvnCommandBufferBindImagesDeferred"
            | "nvnCommandBufferBindSeparateTexturesDeferred"
            | "nvnCommandBufferBindSeparateSamplersDeferred" => {
                let count = usize::try_from(x[3] as i32)
                    .ok()
                    .filter(|&n| n <= 32)
                    .ok_or(Error::Argument)?;
                let bytes = if count == 0 {
                    Vec::new()
                } else {
                    self.read(x[4], count * 8)?
                };
                let mut handles = [0; 32];
                for (handle, bytes) in handles.iter_mut().zip(bytes.chunks_exact(8)) {
                    *handle = u64::from_le_bytes(bytes.try_into().unwrap());
                }
                let record = BindHandles {
                    stage: x[1] as i32,
                    first: x[2] as i32,
                    count: count as i32,
                    handles: if name.ends_with("Deferred") {
                        Operand::Deferred {
                            source: GuestAddr::new(x[4]),
                            captured: handles,
                        }
                    } else {
                        Operand::Immediate(handles)
                    },
                };
                Ok(Some(if name.contains("Images") {
                    Body::BindImg(record)
                } else if name.contains("Samplers") {
                    Body::BindSamp(record)
                } else {
                    Body::BindTex(record)
                }))
            }
            _ => Ok(None),
        }
    }
}
