//! Guest texture builders and immutable initialization identities.
mod creation_trace;
mod mapping;

use super::memory::u64_at;
use super::{Error, Outcome, Runtime, texture_layout};

pub(super) struct Texture {
    pub(super) desc: texture_layout::TexDesc,
    // Initialization validates this once. The immutable definition owns the
    // storage geometry, but current mappings and contents still need admission.
    pub(super) layout: texture_layout::Layout,
    mapping: mapping::Mapping,
    pub(super) storage: u64,
    pub(super) pool: u64,
    pub(super) swizzle: [u8; 4],
}

impl Runtime {
    pub(super) fn texture(&mut self, name: &str, cpu: &mut cpu::Cpu) -> Result<Outcome, Error> {
        let x = cpu.x;
        let address = x[0];
        let mut result = None;
        match name {
            "nvnTextureBuilderSetDefaults" => {
                let device = self.read(address, 8)?;
                let mut bytes = vec![0; 88];
                bytes[..8].copy_from_slice(&device);
                bytes[8..12].copy_from_slice(&1u32.to_le_bytes());
                for offset in [24, 28, 32, 36] {
                    bytes[offset..offset + 4].copy_from_slice(&1u32.to_le_bytes());
                }
                bytes[44..48]
                    .copy_from_slice(&(2u32 << 8 | 3 << 11 | 4 << 14 | 5 << 17).to_le_bytes());
                self.write(address, &bytes)?;
            }
            "nvnTextureBuilderSetDevice" => self.write(address, &x[1].to_le_bytes())?,
            "nvnTextureBuilderSetDepthStencilMode" => {
                // The reference builder has no plane field: texture defaults
                // always sample depth. A view selects stencil independently.
                if x[1] as u32 != 0 {
                    return Err(Error::Unsupported(
                        "texture builder stencil-plane default".into(),
                    ));
                }
            }
            "nvnTextureBuilderSetSwizzle" => {
                let mut packed = u32::from_le_bytes(
                    self.read(address.checked_add(44).ok_or(Error::Argument)?, 4)?
                        .try_into()
                        .unwrap(),
                );
                for (index, &selector) in x[1..5].iter().enumerate() {
                    if selector > 5 {
                        return Err(Error::Argument);
                    }
                    let shift = 8 + index * 3;
                    packed = (packed & !(7 << shift)) | (selector as u32) << shift;
                }
                self.write(
                    address.checked_add(44).ok_or(Error::Argument)?,
                    &packed.to_le_bytes(),
                )?;
            }
            "nvnTextureBuilderSetTarget"
            | "nvnTextureBuilderSetFormat"
            | "nvnTextureBuilderSetFlags"
            | "nvnTextureBuilderSetSamples"
            | "nvnTextureBuilderSetWidth"
            | "nvnTextureBuilderSetHeight"
            | "nvnTextureBuilderSetDepth"
            | "nvnTextureBuilderSetLevels"
            | "nvnTextureBuilderSetStride" => {
                let offset = match name {
                    "nvnTextureBuilderSetTarget" => 8,
                    "nvnTextureBuilderSetFormat" => 12,
                    "nvnTextureBuilderSetFlags" => 16,
                    "nvnTextureBuilderSetSamples" => 20,
                    "nvnTextureBuilderSetWidth" => 24,
                    "nvnTextureBuilderSetHeight" => 28,
                    "nvnTextureBuilderSetDepth" => 32,
                    "nvnTextureBuilderSetLevels" => 36,
                    _ => 40,
                };
                self.write(
                    address.checked_add(offset).ok_or(Error::Argument)?,
                    &(x[1] as u32).to_le_bytes(),
                )?;
            }
            "nvnTextureBuilderSetSize1D"
            | "nvnTextureBuilderSetSize2D"
            | "nvnTextureBuilderSetSize3D" => {
                let sizes = [
                    x[1] as u32,
                    if name.ends_with("1D") { 1 } else { x[2] as u32 },
                    if name.ends_with("3D") { x[3] as u32 } else { 1 },
                ];
                let bytes: Vec<_> = sizes.into_iter().flat_map(u32::to_le_bytes).collect();
                self.write(address.checked_add(24).ok_or(Error::Argument)?, &bytes)?;
            }
            "nvnTextureBuilderSetStorage" => {
                self.write(
                    address.checked_add(48).ok_or(Error::Argument)?,
                    &x[1].to_le_bytes(),
                )?;
                self.write(
                    address.checked_add(56).ok_or(Error::Argument)?,
                    &x[2].to_le_bytes(),
                )?;
            }
            "nvnTextureBuilderSetPackagedTextureData" => self.write(
                address.checked_add(80).ok_or(Error::Argument)?,
                &x[1].to_le_bytes(),
            )?,
            "nvnTextureBuilderSetPackagedTextureLayout" => {
                let layout = if x[1] == 0 {
                    vec![0; 8]
                } else {
                    self.read(x[1], 8)?
                };
                self.write(
                    address.checked_add(64).ok_or(Error::Argument)?,
                    &[u8::from(x[1] != 0)],
                )?;
                self.write(address.checked_add(65).ok_or(Error::Argument)?, &layout)?;
                self.write(
                    address.checked_add(44).ok_or(Error::Argument)?,
                    &[if x[1] == 0 {
                        0
                    } else {
                        layout[0].wrapping_add(1)
                    }],
                )?;
            }
            "nvnTextureBuilderGetStorageSize"
            | "nvnTextureBuilderGetStorageAlignment"
            | "nvnTextureBuilderGetStorageClass" => {
                let bytes = self.read(address, 48)?;
                let desc = description(&bytes[8..48]);
                let layout = texture_layout::layout(&desc)
                    .map_err(|err| Error::Unsupported(format!("texture layout: {err:?}")))?;
                result = Some(match name {
                    "nvnTextureBuilderGetStorageSize" => layout.size,
                    "nvnTextureBuilderGetStorageAlignment" => layout.alignment as u64,
                    _ => u64::from(desc.target != 10),
                });
            }
            "nvnTextureInitialize" => {
                let builder = self.read(x[1], 88)?;
                let desc = description(&builder[8..48]);
                let layout = texture_layout::layout(&desc)
                    .map_err(|err| Error::Unsupported(format!("texture layout: {err:?}")))?;
                let pool_address = u64_at(&builder, 48);
                let (base, size) = self.pool(pool_address)?;
                let offset = u64_at(&builder, 56);
                if offset.checked_add(layout.size).is_none_or(|end| end > size) {
                    return Err(Error::Argument);
                }
                let storage = base.checked_add(offset).ok_or(Error::Argument)?;
                let packaged = u64_at(&builder, 80);
                if packaged != 0 {
                    self.materialize_gpu_textures(storage, layout.size)?;
                    let bytes = self.read(
                        packaged,
                        usize::try_from(layout.size).map_err(|_| Error::Argument)?,
                    )?;
                    self.gpu_write(storage, &bytes)?;
                }
                self.next_program = self.next_program.checked_add(1).ok_or(Error::Argument)?;
                let serial = self.next_program;
                let mut object = vec![0; 128];
                object[..4].copy_from_slice(b"TEX\0");
                object[4..44].copy_from_slice(&builder[8..48]);
                object[44..53].copy_from_slice(&builder[64..73]);
                object[56..64].copy_from_slice(&layout.size.to_le_bytes());
                object[64..72].copy_from_slice(&layout.layer_size.to_le_bytes());
                object[72..76].copy_from_slice(&(layout.alignment as u32).to_le_bytes());
                object[76..80].copy_from_slice(&layout.layers.to_le_bytes());
                object[88..92].copy_from_slice(&layout.tile_h.to_le_bytes());
                object[92..96].copy_from_slice(&layout.tile_d.to_le_bytes());
                object[96..104].copy_from_slice(&storage.to_le_bytes());
                object[104..112].copy_from_slice(&pool_address.to_le_bytes());
                object[112..120].copy_from_slice(&offset.to_le_bytes());
                object[120..128].copy_from_slice(&serial.to_le_bytes());
                self.write(address, &object)?;
                self.live_textures
                    .insert(address, self.shared.texture_owners.lease([serial]));
                self.shared.textures.insert(
                    serial,
                    Texture {
                        mapping: Default::default(),
                        desc,
                        layout,
                        storage,
                        pool: pool_address,
                        swizzle: std::array::from_fn(|index| {
                            ((u32::from_le_bytes(builder[44..48].try_into().unwrap())
                                >> (8 + index * 3))
                                & 7) as u8
                        }),
                    },
                );
                self.trace_texture_creation(cpu, serial);
                if platform::frame_trace::event_enabled("texture_initialize") {
                    let spans = self.gpu_spans(storage, layout.size).ok();
                    let backing = match spans.as_deref() {
                        Some([s]) => Some((s.serial, s.offset, s.size)),
                        _ => None,
                    };
                    platform::frame_trace::event(
                        "texture_initialize",
                        format_args!(
                            "serial={serial} bytes={} packaged={} backing={backing:?} format={}",
                            layout.size,
                            packaged != 0,
                            desc.format
                        ),
                    );
                }
                result = Some(1);
            }
            "nvnTextureFinalize" => {
                self.write(address, &[0; 4])?;
                self.live_textures.remove(&address);
            }
            "nvnTextureGetWidth"
            | "nvnTextureGetHeight"
            | "nvnTextureGetDepth"
            | "nvnTextureGetStorageSize"
            | "nvnTextureGetFlags"
            | "nvnTextureGetStorageClass"
            | "nvnTextureGetTextureAddress" => {
                let bytes = self.read(address, 128)?;
                let serial = u64_at(&bytes, 120);
                let texture = self
                    .shared
                    .textures
                    .get(&serial)
                    .ok_or(Error::Object(address))?;
                result = Some(match name {
                    "nvnTextureGetWidth" => u64::from(texture.desc.width),
                    "nvnTextureGetHeight" => u64::from(texture.desc.height),
                    "nvnTextureGetDepth" => u64::from(texture.desc.depth),
                    "nvnTextureGetFlags" => u64::from(texture.desc.flags),
                    "nvnTextureGetStorageClass" => u64::from(texture.desc.target != 10),
                    "nvnTextureGetTextureAddress" => texture.storage,
                    _ => u64_at(&bytes, 56),
                });
            }
            _ => return Err(Error::Unsupported(name.into())),
        }
        self.retire_texture_candidates()?;
        if let Some(value) = result {
            cpu.x[0] = value;
        }
        Ok(Outcome::Done)
    }
}

pub(super) fn description(bytes: &[u8]) -> texture_layout::TexDesc {
    let word = |offset| u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
    texture_layout::TexDesc {
        target: word(0),
        format: word(4),
        flags: word(8),
        samples: word(12),
        width: word(16),
        height: word(20),
        depth: word(24),
        levels: word(28),
        stride: word(32),
        packaged: bytes[36],
    }
}
