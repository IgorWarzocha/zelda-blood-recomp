//! Packed by-value NVN graphics objects. SDK setters and inline guest stores
//! operate on the same bytes, not a separate host state catalogue.
use super::{BootFault, Call, add, count, fault};
use crate::active;

pub(super) const BLEND: u64 = 2 << 3 | 1 << 10 | 2 << 17 | 1 << 24 | 1 << 31 | 1 << 34;
pub(super) const COLOR: u32 = 3 << 8 | 8 << 12;
pub(super) const POLYGON: u32 = 1 << 2 | 2 << 3;
pub(super) const DEPTH: u64 =
    2 | 2 << 2 | 8 << 7 | 8 << 11 | 1 << 15 | 1 << 19 | 1 << 23 | 1 << 27 | 1 << 31 | 1 << 35;

/// Compile-time classified `Owner::StateObject` operation, avoiding runtime
/// string splitting/matching on hot `nvn*State*` calls.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::graphics) enum StateObjectOp {
    SetDefaults {
        bytes: u8,
        reset: u64,
    },
    SetScalar {
        bytes: u8,
        shift: u8,
        width: u8,
        boolean: bool,
    },
    GetScalar {
        bytes: u8,
        shift: u8,
        width: u8,
    },
    ColorSetBlendEnable,
    ColorGetBlendEnable,
    BlendSetFunc,
    BlendGetFunc,
    BlendSetEquation,
    BlendGetEquation,
    ChannelMaskSet,
    ChannelMaskGet,
    VertexAttribSetFormat,
    VertexAttribGetFormat,
    DepthStencilSetStencilFunc,
    DepthStencilGetStencilFunc,
    DepthStencilSetStencilOp,
    DepthStencilGetStencilOp,
    MultisampleSetDefaults,
    MultisampleSetByte {
        offset: u8,
        boolean: bool,
    },
    MultisampleGetByte {
        offset: u8,
    },
}

impl StateObjectOp {
    pub(in crate::graphics) const fn named(name: &str) -> Option<Self> {
        use StateObjectOp as O;
        Some(match name.as_bytes() {
            b"nvnBlendStateSetDefaults" => O::SetDefaults {
                bytes: 8,
                reset: BLEND,
            },
            b"nvnColorStateSetDefaults" => O::SetDefaults {
                bytes: 4,
                reset: COLOR as u64,
            },
            b"nvnChannelMaskStateSetDefaults" => O::SetDefaults {
                bytes: 4,
                reset: u32::MAX as u64,
            },
            b"nvnPolygonStateSetDefaults" => O::SetDefaults {
                bytes: 4,
                reset: POLYGON as u64,
            },
            b"nvnDepthStencilStateSetDefaults" => O::SetDefaults {
                bytes: 8,
                reset: DEPTH,
            },
            b"nvnVertexAttribStateSetDefaults" => O::SetDefaults { bytes: 4, reset: 0 },
            b"nvnVertexStreamStateSetDefaults" => O::SetDefaults { bytes: 8, reset: 0 },
            b"nvnBlendStateSetBlendTarget" => O::SetScalar {
                bytes: 8,
                shift: 0,
                width: 3,
                boolean: false,
            },
            b"nvnBlendStateGetBlendTarget" => O::GetScalar {
                bytes: 8,
                shift: 0,
                width: 3,
            },
            b"nvnColorStateSetBlendEnable" => O::ColorSetBlendEnable,
            b"nvnColorStateGetBlendEnable" => O::ColorGetBlendEnable,
            b"nvnColorStateSetLogicOp" => O::SetScalar {
                bytes: 4,
                shift: 8,
                width: 4,
                boolean: false,
            },
            b"nvnColorStateGetLogicOp" => O::GetScalar {
                bytes: 4,
                shift: 8,
                width: 4,
            },
            b"nvnColorStateSetAlphaTest" => O::SetScalar {
                bytes: 4,
                shift: 12,
                width: 4,
                boolean: false,
            },
            b"nvnColorStateGetAlphaTest" => O::GetScalar {
                bytes: 4,
                shift: 12,
                width: 4,
            },
            b"nvnPolygonStateSetCullFace" => O::SetScalar {
                bytes: 4,
                shift: 0,
                width: 2,
                boolean: false,
            },
            b"nvnPolygonStateGetCullFace" => O::GetScalar {
                bytes: 4,
                shift: 0,
                width: 2,
            },
            b"nvnPolygonStateSetFrontFace" => O::SetScalar {
                bytes: 4,
                shift: 2,
                width: 1,
                boolean: false,
            },
            b"nvnPolygonStateGetFrontFace" => O::GetScalar {
                bytes: 4,
                shift: 2,
                width: 1,
            },
            b"nvnPolygonStateSetPolygonMode" => O::SetScalar {
                bytes: 4,
                shift: 3,
                width: 2,
                boolean: false,
            },
            b"nvnPolygonStateGetPolygonMode" => O::GetScalar {
                bytes: 4,
                shift: 3,
                width: 2,
            },
            b"nvnPolygonStateSetPolygonOffsetEnables" => O::SetScalar {
                bytes: 4,
                shift: 5,
                width: 3,
                boolean: false,
            },
            b"nvnPolygonStateGetPolygonOffsetEnables" => O::GetScalar {
                bytes: 4,
                shift: 5,
                width: 3,
            },
            b"nvnDepthStencilStateSetDepthTestEnable" => O::SetScalar {
                bytes: 8,
                shift: 0,
                width: 1,
                boolean: true,
            },
            b"nvnDepthStencilStateGetDepthTestEnable" => O::GetScalar {
                bytes: 8,
                shift: 0,
                width: 1,
            },
            b"nvnDepthStencilStateSetDepthWriteEnable" => O::SetScalar {
                bytes: 8,
                shift: 1,
                width: 1,
                boolean: true,
            },
            b"nvnDepthStencilStateGetDepthWriteEnable" => O::GetScalar {
                bytes: 8,
                shift: 1,
                width: 1,
            },
            b"nvnDepthStencilStateSetDepthFunc" => O::SetScalar {
                bytes: 8,
                shift: 2,
                width: 4,
                boolean: false,
            },
            b"nvnDepthStencilStateGetDepthFunc" => O::GetScalar {
                bytes: 8,
                shift: 2,
                width: 4,
            },
            b"nvnDepthStencilStateSetStencilTestEnable" => O::SetScalar {
                bytes: 8,
                shift: 6,
                width: 1,
                boolean: true,
            },
            b"nvnDepthStencilStateGetStencilTestEnable" => O::GetScalar {
                bytes: 8,
                shift: 6,
                width: 1,
            },
            b"nvnVertexAttribStateSetStreamIndex" => O::SetScalar {
                bytes: 4,
                shift: 27,
                width: 5,
                boolean: false,
            },
            b"nvnVertexAttribStateGetStreamIndex" => O::GetScalar {
                bytes: 4,
                shift: 27,
                width: 5,
            },
            b"nvnVertexStreamStateSetStride" => O::SetScalar {
                bytes: 8,
                shift: 0,
                width: 32,
                boolean: false,
            },
            b"nvnVertexStreamStateGetStride" => O::GetScalar {
                bytes: 8,
                shift: 0,
                width: 32,
            },
            b"nvnVertexStreamStateSetDivisor" => O::SetScalar {
                bytes: 8,
                shift: 32,
                width: 32,
                boolean: false,
            },
            b"nvnVertexStreamStateGetDivisor" => O::GetScalar {
                bytes: 8,
                shift: 32,
                width: 32,
            },
            b"nvnBlendStateSetBlendFunc" => O::BlendSetFunc,
            b"nvnBlendStateGetBlendFunc" => O::BlendGetFunc,
            b"nvnBlendStateSetBlendEquation" => O::BlendSetEquation,
            b"nvnBlendStateGetBlendEquation" => O::BlendGetEquation,
            b"nvnChannelMaskStateSetChannelMask" => O::ChannelMaskSet,
            b"nvnChannelMaskStateGetChannelMask" => O::ChannelMaskGet,
            b"nvnVertexAttribStateSetFormat" => O::VertexAttribSetFormat,
            b"nvnVertexAttribStateGetFormat" => O::VertexAttribGetFormat,
            b"nvnDepthStencilStateSetStencilFunc" => O::DepthStencilSetStencilFunc,
            b"nvnDepthStencilStateGetStencilFunc" => O::DepthStencilGetStencilFunc,
            b"nvnDepthStencilStateSetStencilOp" => O::DepthStencilSetStencilOp,
            b"nvnDepthStencilStateGetStencilOp" => O::DepthStencilGetStencilOp,
            b"nvnMultisampleStateSetDefaults" => O::MultisampleSetDefaults,
            b"nvnMultisampleStateSetMultisampleEnable" => O::MultisampleSetByte {
                offset: 0,
                boolean: true,
            },
            b"nvnMultisampleStateGetMultisampleEnable" => O::MultisampleGetByte { offset: 0 },
            b"nvnMultisampleStateSetSamples" => O::MultisampleSetByte {
                offset: 1,
                boolean: false,
            },
            b"nvnMultisampleStateGetSamples" => O::MultisampleGetByte { offset: 1 },
            b"nvnMultisampleStateSetAlphaToCoverageEnable" => O::MultisampleSetByte {
                offset: 2,
                boolean: true,
            },
            b"nvnMultisampleStateGetAlphaToCoverageEnable" => O::MultisampleGetByte { offset: 2 },
            b"nvnMultisampleStateSetAlphaToCoverageDither" => O::MultisampleSetByte {
                offset: 3,
                boolean: true,
            },
            b"nvnMultisampleStateGetAlphaToCoverageDither" => O::MultisampleGetByte { offset: 3 },
            b"nvnMultisampleStateSetRasterSamples" => O::MultisampleSetByte {
                offset: 4,
                boolean: false,
            },
            b"nvnMultisampleStateGetRasterSamples" => O::MultisampleGetByte { offset: 4 },
            b"nvnMultisampleStateSetSampleLocationsEnable" => O::MultisampleSetByte {
                offset: 8,
                boolean: true,
            },
            b"nvnMultisampleStateGetSampleLocationsEnable" => O::MultisampleGetByte { offset: 8 },
            _ => return None,
        })
    }
}

#[inline]
pub(in crate::graphics) fn invoke_op(
    call: &mut Call<'_>,
    op: StateObjectOp,
) -> Result<(), BootFault> {
    use StateObjectOp as O;
    let x = call.cpu.x;
    match op {
        O::SetDefaults { bytes, reset } => {
            call.write(x[0], &reset.to_le_bytes()[..bytes as usize])?;
        }
        O::SetScalar {
            bytes,
            shift,
            width,
            boolean,
        } => {
            let arg = if boolean {
                u64::from(x[1] as u8 != 0)
            } else {
                x[1]
            };
            let bits = mask(width as u32) << shift;
            let shifted = (arg << shift) & bits;
            update_word(x[0], bytes as usize, |word| (word & !bits) | shifted)?;
        }
        O::GetScalar {
            bytes,
            shift,
            width,
        } => {
            call.cpu.x[0] = (read(call, bytes as usize, x[0])? >> shift) & mask(width as u32);
        }
        O::ColorSetBlendEnable => {
            let shift = count(x[1], 7)? as u32;
            let bit = 1u64 << shift;
            let val = u64::from(x[2] as u8 != 0) << shift;
            update_word(x[0], 4, |word| (word & !bit) | val)?;
        }
        O::ColorGetBlendEnable => {
            let shift = count(x[1], 7)? as u32;
            call.cpu.x[0] = (read(call, 4, x[0])? >> shift) & 1;
        }
        O::BlendSetFunc => {
            const BITS: u64 = ((1u64 << 28) - 1) << 3;
            let val = ((x[1] & 0x7f) << 3)
                | ((x[2] & 0x7f) << 10)
                | ((x[3] & 0x7f) << 17)
                | ((x[4] & 0x7f) << 24);
            update_word(x[0], 8, |word| (word & !BITS) | val)?;
        }
        O::BlendGetFunc => {
            let packed = read(call, 8, x[0])?;
            for (index, shift) in [3u32, 10, 17, 24].into_iter().enumerate() {
                call.write(
                    x[index + 1],
                    &(((packed >> shift) & 0x7f) as u32).to_le_bytes(),
                )?;
            }
        }
        O::BlendSetEquation => {
            const BITS: u64 = 0x3f << 31;
            let val = ((x[1] & 7) << 31) | ((x[2] & 7) << 34);
            update_word(x[0], 8, |word| (word & !BITS) | val)?;
        }
        O::BlendGetEquation => {
            let packed = read(call, 8, x[0])?;
            call.write(x[1], &(((packed >> 31) & 7) as u32).to_le_bytes())?;
            call.write(x[2], &(((packed >> 34) & 7) as u32).to_le_bytes())?;
        }
        O::ChannelMaskSet => {
            let shift = count(x[1], 7)? as u32 * 4;
            let bits = 0xfu64 << shift;
            let val = (u64::from(x[2] as u8 != 0)
                | (u64::from(x[3] as u8 != 0) << 1)
                | (u64::from(x[4] as u8 != 0) << 2)
                | (u64::from(x[5] as u8 != 0) << 3))
                << shift;
            update_word(x[0], 4, |word| (word & !bits) | val)?;
        }
        O::ChannelMaskGet => {
            let shift = count(x[1], 7)? as u32 * 4;
            let packed = read(call, 4, x[0])?;
            for index in 0..4u32 {
                call.write(
                    x[index as usize + 2],
                    &[((packed >> (shift + index)) & 1) as u8],
                )?;
            }
        }
        O::VertexAttribSetFormat => {
            if x[2] >= 1 << 19 {
                return Err(fault("NVN vertex attribute offset exceeds 19 bits"));
            }
            const BITS: u64 = (1u64 << 27) - 1;
            let val = (x[1] & 0xff) | ((x[2] & 0x7ffff) << 8);
            update_word(x[0], 4, |word| (word & !BITS) | val)?;
        }
        O::VertexAttribGetFormat => {
            let packed = read(call, 4, x[0])?;
            call.write(x[1], &((packed & 0xff) as u32).to_le_bytes())?;
            call.write(x[2], &(((packed >> 8) & 0x7ffff) as u32).to_le_bytes())?;
        }
        O::DepthStencilSetStencilFunc => {
            let face = stencil_face(x[1])?;
            let func = x[2] & 0xf;
            let mut bits = 0u64;
            let mut val = 0u64;
            if face & 1 != 0 {
                bits |= 0xf << 7;
                val |= func << 7;
            }
            if face & 2 != 0 {
                bits |= 0xf << 11;
                val |= func << 11;
            }
            update_word(x[0], 8, |word| (word & !bits) | val)?;
        }
        O::DepthStencilGetStencilFunc => {
            let face = stencil_face(x[1])?;
            let shift = if face == 2 { 11 } else { 7 };
            call.cpu.x[0] = (read(call, 8, x[0])? >> shift) & 15;
        }
        O::DepthStencilSetStencilOp => {
            let face = stencil_face(x[1])?;
            let packed_ops = (x[2] & 0xf) | ((x[3] & 0xf) << 4) | ((x[4] & 0xf) << 8);
            let mut bits = 0u64;
            let mut val = 0u64;
            if face & 1 != 0 {
                bits |= 0xfff << 15;
                val |= packed_ops << 15;
            }
            if face & 2 != 0 {
                bits |= 0xfff << 27;
                val |= packed_ops << 27;
            }
            update_word(x[0], 8, |word| (word & !bits) | val)?;
        }
        O::DepthStencilGetStencilOp => {
            let face = stencil_face(x[1])?;
            let start = if face == 2 { 27 } else { 15 };
            let packed = read(call, 8, x[0])?;
            call.write(x[2], &(((packed >> start) & 0xf) as u32).to_le_bytes())?;
            call.write(
                x[3],
                &(((packed >> (start + 4)) & 0xf) as u32).to_le_bytes(),
            )?;
            call.write(
                x[4],
                &(((packed >> (start + 8)) & 0xf) as u32).to_le_bytes(),
            )?;
        }
        O::MultisampleSetDefaults => {
            call.write(x[0], &[1, 0, 0, 0, 0, 0, 0, 0, 0, 0])?;
        }
        O::MultisampleSetByte { offset, boolean } => {
            let address = add(x[0], offset as u64)?;
            let value = if boolean {
                u8::from(x[1] as u8 != 0)
            } else {
                count(x[1], 16)? as u8
            };
            call.write(address, &[value])?;
        }
        O::MultisampleGetByte { offset } => {
            let address = add(x[0], offset as u64)?;
            let [value] = call.read_array(address)?;
            call.cpu.x[0] = value.into();
        }
    }
    Ok(())
}

#[inline]
fn stencil_face(raw: u64) -> Result<usize, BootFault> {
    count(raw, 3).and_then(|faces| {
        if faces == 0 {
            Err(fault("NVN stencil state requires a face"))
        } else {
            Ok(faces)
        }
    })
}

#[inline]
fn mask(width: u32) -> u64 {
    (1u64 << width) - 1
}

#[inline]
fn read(call: &Call<'_>, width: usize, address: u64) -> Result<u64, BootFault> {
    if width == 4 {
        Ok(u64::from(u32::from_le_bytes(call.read_array(address)?)))
    } else {
        Ok(u64::from_le_bytes(call.read_array(address)?))
    }
}

#[inline]
fn update_word(
    address: u64,
    width: usize,
    update: impl FnOnce(u64) -> u64,
) -> Result<(), BootFault> {
    active::update_guest_le(address, width, update).map_err(|detail| BootFault::Memory { detail })
}
