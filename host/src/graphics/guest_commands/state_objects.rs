//! Packed by-value NVN graphics objects. SDK setters and inline guest stores
//! operate on the same bytes, not a separate host state catalogue.
use super::{BootFault, Call, add, count, fault};
use crate::active;

pub(super) const BLEND: u64 = 2 << 3 | 1 << 10 | 2 << 17 | 1 << 24 | 1 << 31 | 1 << 34;
pub(super) const COLOR: u32 = 3 << 8 | 8 << 12;
pub(super) const POLYGON: u32 = 1 << 2 | 2 << 3;
pub(super) const DEPTH: u64 =
    2 | 2 << 2 | 8 << 7 | 8 << 11 | 1 << 15 | 1 << 19 | 1 << 23 | 1 << 27 | 1 << 31 | 1 << 35;

pub(in crate::graphics) fn invoke(call: &mut Call<'_>, name: &str) -> Result<bool, BootFault> {
    let Some((object, op)) = name.strip_prefix("nvn").and_then(|s| s.split_once("State")) else {
        return Ok(false);
    };
    if object == "Multisample" {
        return multisample(call, op);
    }
    let (bytes, reset) = match object {
        "Blend" => (8, BLEND),
        "Color" => (4, u64::from(COLOR)),
        "ChannelMask" => (4, u64::from(u32::MAX)),
        "Polygon" => (4, u64::from(POLYGON)),
        "DepthStencil" => (8, DEPTH),
        "VertexAttrib" => (4, 0),
        "VertexStream" => (8, 0),
        _ => return Ok(false),
    };
    let x = call.cpu.x;
    if op == "SetDefaults" {
        call.write(x[0], &reset.to_le_bytes()[..bytes])?;
        return Ok(true);
    }
    let (setter, field) = if let Some(name) = op.strip_prefix("Set") {
        (true, name)
    } else if let Some(name) = op.strip_prefix("Get") {
        (false, name)
    } else {
        return Ok(false);
    };
    let word = |shift, width| (shift, width, false);
    let flag = |shift| (shift, 1, true);
    let scalar = match (object, field) {
        ("Blend", "BlendTarget") => Some(word(0, 3)),
        ("Color", "BlendEnable") => Some(flag(count(x[1], 7)? as u32)),
        ("Color", "LogicOp") => Some(word(8, 4)),
        ("Color", "AlphaTest") => Some(word(12, 4)),
        ("Polygon", "CullFace") => Some(word(0, 2)),
        ("Polygon", "FrontFace") => Some(word(2, 1)),
        ("Polygon", "PolygonMode") => Some(word(3, 2)),
        ("Polygon", "PolygonOffsetEnables") => Some(word(5, 3)),
        ("DepthStencil", "DepthTestEnable") => Some(flag(0)),
        ("DepthStencil", "DepthWriteEnable") => Some(flag(1)),
        ("DepthStencil", "DepthFunc") => Some(word(2, 4)),
        ("DepthStencil", "StencilTestEnable") => Some(flag(6)),
        ("VertexAttrib", "StreamIndex") => Some(word(27, 5)),
        ("VertexStream", "Stride") => Some(word(0, 32)),
        ("VertexStream", "Divisor") => Some(word(32, 32)),
        _ => None,
    };
    if let Some((shift, width, boolean)) = scalar {
        if setter {
            let arg = x[if field == "BlendEnable" { 2 } else { 1 }];
            let arg = if boolean {
                u64::from(arg as u8 != 0)
            } else {
                arg
            };
            update(x[0], bytes, &[(shift, width, arg)])?;
        } else {
            call.cpu.x[0] = read(call, bytes, x[0])? >> shift & mask(width);
        }
        return Ok(true);
    }

    let channel_shift = || count(x[1], 7).map(|i| i as u32 * 4);
    let stencil_face = || {
        count(x[1], 3).and_then(|faces| {
            if faces == 0 {
                Err(fault("NVN stencil state requires a face"))
            } else {
                Ok(faces)
            }
        })
    };
    let mut fields = [(0, 0, 0); 6];
    let mut n = 0;
    let mut put = |shift, width, register| {
        fields[n] = (shift, width, register);
        n += 1;
    };
    match (object, field) {
        ("Blend", "BlendFunc") => {
            for (index, shift) in [3, 10, 17, 24].into_iter().enumerate() {
                put(shift, 7, index + 1);
            }
        }
        ("Blend", "BlendEquation") => {
            for (index, shift) in [31, 34].into_iter().enumerate() {
                put(shift, 3, index + 1);
            }
        }
        ("ChannelMask", "ChannelMask") => {
            let shift = channel_shift()?;
            for index in 0..4 {
                put(shift + index as u32, 1, index + 2);
            }
        }
        ("VertexAttrib", "Format") => {
            if setter && x[2] >= 1 << 19 {
                return Err(fault("NVN vertex attribute offset exceeds 19 bits"));
            }
            put(0, 8, 1);
            put(8, 19, 2);
        }
        ("DepthStencil", "StencilFunc") => {
            let face = stencil_face()?;
            if setter {
                if face & 1 != 0 {
                    put(7, 4, 2);
                }
                if face & 2 != 0 {
                    put(11, 4, 2);
                }
            } else {
                let shift = if face == 2 { 11 } else { 7 };
                call.cpu.x[0] = read(call, bytes, x[0])? >> shift & 15;
                return Ok(true);
            }
        }
        ("DepthStencil", "StencilOp") => {
            let face = stencil_face()?;
            for (f, start) in [(1, 15), (2, 27)] {
                if (setter && face & f != 0) || (!setter && f == if face == 2 { 2 } else { 1 }) {
                    for index in 0..3 {
                        put(start + 4 * index as u32, 4, index + 2);
                    }
                }
            }
        }
        _ => return Ok(false),
    }
    if setter {
        let change: [(u32, u32, u64); 6] = fields.map(|(shift, width, register)| {
            let arg = if width == 1 {
                u64::from(x[register] as u8 != 0)
            } else {
                x[register]
            };
            (shift, width, arg)
        });
        update(x[0], bytes, &change[..n])?;
    } else {
        let packed = read(call, bytes, x[0])?;
        for &(shift, width, register) in &fields[..n] {
            let value = ((packed >> shift & mask(width)) as u32).to_le_bytes();
            call.write(x[register], &value[..if width == 1 { 1 } else { 4 }])?;
        }
    }
    Ok(true)
}

fn mask(width: u32) -> u64 {
    (1 << width) - 1
}

fn read(call: &Call<'_>, width: usize, address: u64) -> Result<u64, BootFault> {
    if width == 4 {
        Ok(u64::from(u32::from_le_bytes(call.read_array(address)?)))
    } else {
        Ok(u64::from_le_bytes(call.read_array(address)?))
    }
}

fn update(address: u64, width: usize, fields: &[(u32, u32, u64)]) -> Result<(), BootFault> {
    active::with_space(|space| {
        let address = memory::GuestAddr::new(address);
        let mut raw = [0; 8];
        space.read(address, &mut raw[..width])?;
        let mut word = u64::from_le_bytes(raw);
        for &(shift, width, value) in fields {
            let mask = mask(width) << shift;
            word = (word & !mask) | (value << shift & mask);
        }
        space.write(address, &word.to_le_bytes()[..width])
    })
    .map_err(|detail| BootFault::Memory { detail })
}

fn multisample(call: &mut Call<'_>, op: &str) -> Result<bool, BootFault> {
    let x = call.cpu.x;
    if op == "SetDefaults" {
        call.write(x[0], &[1, 0, 0, 0, 0, 0, 0, 0, 0, 0])?;
        return Ok(true);
    }
    let (setter, field) = if let Some(name) = op.strip_prefix("Set") {
        (true, name)
    } else if let Some(name) = op.strip_prefix("Get") {
        (false, name)
    } else {
        return Ok(false);
    };
    let (offset, boolean) = match field {
        "MultisampleEnable" => (0, true),
        "Samples" => (1, false),
        "AlphaToCoverageEnable" => (2, true),
        "AlphaToCoverageDither" => (3, true),
        "RasterSamples" => (4, false),
        "SampleLocationsEnable" => (8, true),
        _ => return Ok(false),
    };
    let address = add(x[0], offset)?;
    if setter {
        let value = if boolean {
            u8::from(x[1] as u8 != 0)
        } else {
            count(x[1], 16)? as u8
        };
        call.write(address, &[value])?;
    } else {
        let [value] = call.read_array(address)?;
        call.cpu.x[0] = value.into();
    }
    Ok(true)
}
