use super::{Error, Runtime};
use crate::record::*;

impl Runtime {
    pub(super) fn copy_region(&self, address: u64) -> Result<CopyRegion, Error> {
        let bytes = self.read(address, 24)?;
        let mut values = [0; 6];
        for (value, bytes) in values.iter_mut().zip(bytes.chunks_exact(4)) {
            *value = i32::from_le_bytes(bytes.try_into().unwrap());
        }
        let [x, y, z, width, height, depth] = values;
        Ok(CopyRegion {
            x,
            y,
            z,
            width,
            height,
            depth,
        })
    }

    pub(super) fn record_transfer(&self, name: &str, x: &[u64; 32]) -> Result<Option<Body>, Error> {
        Ok(Some(match name {
            "nvnCommandBufferUpdateUniformBuffer" => {
                let size = usize::try_from(x[4]).map_err(|_| Error::Argument)?;
                if size > 16 << 20 || x[3].checked_add(x[4]).is_none_or(|end| end > x[2]) {
                    return Err(Error::Argument);
                }
                Body::UpdateUb(UpdateUniform {
                    dst: GuestAddr::new(x[1].checked_add(x[3]).ok_or(Error::Argument)?),
                    data: if size == 0 {
                        Vec::new()
                    } else {
                        self.read(x[5], size)?
                    },
                })
            }
            "nvnCommandBufferCopyBufferToTexture" => Body::CopyB2T(CopyBufferToTexture {
                source: GuestAddr::new(x[1]),
                texture: TextureSerial::new(self.texture_serial(x[2])?),
                view: self.read_view(x[3])?,
                region: self.copy_region(x[4])?,
                flags: x[5] as i32,
            }),
            "nvnCommandBufferCopyTextureToBuffer" => Body::CopyT2B(CopyTextureToBuffer {
                destination: GuestAddr::new(x[4]),
                texture: TextureSerial::new(self.texture_serial(x[1])?),
                view: self.read_view(x[2])?,
                region: self.copy_region(x[3])?,
                flags: x[5] as i32,
            }),
            "nvnCommandBufferCopyTextureToTexture" => Body::CopyT2T(CopyTexture {
                src: TextureSerial::new(self.texture_serial(x[1])?),
                dst: TextureSerial::new(self.texture_serial(x[4])?),
                src_view: self.read_view(x[2])?,
                dst_view: self.read_view(x[5])?,
                src_region: self.copy_region(x[3])?,
                dst_region: self.copy_region(x[6])?,
                flags: x[7] as i32,
            }),
            "nvnCommandBufferDownsample" => {
                let src = TextureSerial::new(self.texture_serial(x[1])?);
                let dst = TextureSerial::new(self.texture_serial(x[2])?);
                let region = |serial: TextureSerial| -> Result<CopyRegion, Error> {
                    let desc = self
                        .textures
                        .get(&serial.value())
                        .ok_or(Error::Object(serial.value()))?
                        .desc;
                    Ok(CopyRegion {
                        x: 0,
                        y: 0,
                        z: 0,
                        width: i32::try_from(desc.width).map_err(|_| Error::Argument)?,
                        height: i32::try_from(desc.height).map_err(|_| Error::Argument)?,
                        depth: 1,
                    })
                };
                Body::CopyT2T(CopyTexture {
                    src,
                    dst,
                    src_view: None,
                    dst_view: None,
                    src_region: region(src)?,
                    dst_region: region(dst)?,
                    flags: 1,
                })
            }
            "nvnCommandBufferSetCopyRowStride" | "nvnCommandBufferSetCopyImageStride" => {
                Body::CopyStride(CopyStride {
                    stride: x[1] as i64,
                    image: u32::from(name.contains("Image")),
                })
            }
            "nvnCommandBufferClearTexture" | "nvnCommandBufferClearTextureui" => {
                let bytes = self.read(x[4], 16)?;
                let mut words = [0; 4];
                for (word, bytes) in words.iter_mut().zip(bytes.chunks_exact(4)) {
                    *word = u32::from_le_bytes(bytes.try_into().unwrap());
                }
                Body::ClearTex(ClearTexture {
                    texture: TextureSerial::new(self.texture_serial(x[1])?),
                    view: self.read_view(x[2])?,
                    region: self.copy_region(x[3])?,
                    mask: x[5] as i32,
                    color: if name.ends_with("ui") {
                        ClearTexel::Uint(words)
                    } else {
                        ClearTexel::Float(words.map(f32::from_bits))
                    },
                })
            }
            _ => return Ok(None),
        }))
    }

    pub(super) fn texture_region_api(
        &mut self,
        name: &str,
        cpu: &mut cpu::Cpu,
    ) -> Result<Option<super::Outcome>, Error> {
        if !matches!(
            name,
            "nvnTextureReadTexels"
                | "nvnTextureReadTexelsStrided"
                | "nvnTextureWriteTexels"
                | "nvnTextureWriteTexelsStrided"
                | "nvnTextureFlushTexels"
                | "nvnTextureInvalidateTexels"
        ) {
            return Ok(None);
        }
        let x = cpu.x;
        let serial = self.texture_serial(x[0])?;
        // Reads and partial writes both require the newest completed GPU bytes
        // before any CPU mutation, including bytes outside the written region.
        let texture = self.textures.get(&serial).ok_or(Error::Object(serial))?;
        let size = super::texture_layout::layout(&texture.desc)
            .map_err(|e| Error::Unsupported(format!("texture region layout: {e:?}")))?
            .size;
        self.materialize_gpu_textures(texture.storage, size)?;
        let view = self.read_view(x[1])?;
        let region = self.copy_region(x[2])?;
        if name.contains("Flush") || name.contains("Invalidate") {
            // Replay always downloads completed image writes into this backing.
            self.texture_region(serial, view, region, None)?;
            std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
        } else {
            self.copy_texture_buffer(
                serial,
                view,
                region,
                super::texture_region::Buffer::Cpu(x[3]),
                if name.ends_with("Strided") { x[4] } else { 0 },
                if name.ends_with("Strided") { x[5] } else { 0 },
                name.contains("Write"),
            )?;
        }
        Ok(Some(super::Outcome::Done))
    }
}
