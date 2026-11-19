//! Packed NVN state ABI, shared with guest inline code and memcpy.
use super::memory::CpuMemory;
use super::{Error, Outcome, Runtime};

impl Runtime {
    pub(super) fn state_object(&self, name: &str, cpu: &cpu::Cpu) -> Result<Outcome, Error> {
        set_state(&CpuMemory(&self.shared.memory), name, cpu).map(|()| Outcome::Done)
    }
}

pub(super) fn set_state(memory: &CpuMemory<'_>, name: &str, cpu: &cpu::Cpu) -> Result<(), Error> {
    let x = &cpu.x;
    let mut clear_mask = 0u64;
    let mut bits = 0u64;
    let mut field = |shift: u32, width: u32, value: u64| {
        let mask = ((1u64 << width) - 1) << shift;
        clear_mask |= mask;
        bits = (bits & !mask) | (value << shift & mask);
    };
    let (size, default): (usize, Option<u64>) = match name {
        "nvnBlendStateSetDefaults" => (
            8,
            Some(2 << 3 | 1 << 10 | 2 << 17 | 1 << 24 | 1 << 31 | 1 << 34),
        ),
        "nvnColorStateSetDefaults" => (4, Some(3 << 8 | 8 << 12)),
        "nvnChannelMaskStateSetDefaults" => (4, Some(0xffff_ffff)),
        "nvnPolygonStateSetDefaults" => (4, Some(1 << 2 | 2 << 3)),
        "nvnDepthStencilStateSetDefaults" => (
            8,
            Some(
                2 | 2 << 2
                    | 8 << 7
                    | 8 << 11
                    | 1 << 15
                    | 1 << 19
                    | 1 << 23
                    | 1 << 27
                    | 1 << 31
                    | 1 << 35,
            ),
        ),
        "nvnVertexAttribStateSetDefaults" => (4, Some(0)),
        "nvnVertexStreamStateSetDefaults" => (8, Some(0)),
        "nvnBlendStateSetBlendTarget" => {
            field(0, 3, x[1]);
            (8, None)
        }
        "nvnBlendStateSetBlendFunc" => {
            for (index, shift) in [3, 10, 17, 24].into_iter().enumerate() {
                field(shift, 7, x[index + 1]);
            }
            (8, None)
        }
        "nvnBlendStateSetBlendEquation" => {
            field(31, 3, x[1]);
            field(34, 3, x[2]);
            (8, None)
        }
        "nvnColorStateSetBlendEnable" => {
            if x[1] > 7 {
                return Err(Error::Argument);
            }
            field(x[1] as u32, 1, u64::from(x[2] & 0xff != 0));
            (4, None)
        }
        "nvnColorStateSetLogicOp" => {
            field(8, 4, x[1]);
            (4, None)
        }
        "nvnColorStateSetAlphaTest" => {
            field(12, 4, x[1]);
            (4, None)
        }
        "nvnChannelMaskStateSetChannelMask" => {
            if x[1] > 7 {
                return Err(Error::Argument);
            }
            for (index, value) in x[2..6].iter().enumerate() {
                field(
                    x[1] as u32 * 4 + index as u32,
                    1,
                    u64::from(value & 0xff != 0),
                );
            }
            (4, None)
        }
        "nvnPolygonStateSetCullFace" => {
            field(0, 2, x[1]);
            (4, None)
        }
        "nvnPolygonStateSetFrontFace" => {
            field(2, 1, x[1]);
            (4, None)
        }
        "nvnPolygonStateSetPolygonMode" => {
            field(3, 2, x[1]);
            (4, None)
        }
        "nvnPolygonStateSetPolygonOffsetEnables" => {
            field(5, 3, x[1]);
            (4, None)
        }
        "nvnDepthStencilStateSetDepthTestEnable" => {
            field(0, 1, u64::from(x[1] & 0xff != 0));
            (8, None)
        }
        "nvnDepthStencilStateSetDepthWriteEnable" => {
            field(1, 1, u64::from(x[1] & 0xff != 0));
            (8, None)
        }
        "nvnDepthStencilStateSetDepthFunc" => {
            field(2, 4, x[1]);
            (8, None)
        }
        "nvnDepthStencilStateSetStencilTestEnable" => {
            field(6, 1, u64::from(x[1] & 0xff != 0));
            (8, None)
        }
        "nvnDepthStencilStateSetStencilFunc" => {
            if x[1] & 1 != 0 {
                field(7, 4, x[2]);
            }
            if x[1] & 2 != 0 {
                field(11, 4, x[2]);
            }
            (8, None)
        }
        "nvnDepthStencilStateSetStencilOp" => {
            for (face, shifts) in [(1, [15, 19, 23]), (2, [27, 31, 35])] {
                if x[1] & face != 0 {
                    for (index, shift) in shifts.into_iter().enumerate() {
                        field(shift, 4, x[index + 2]);
                    }
                }
            }
            (8, None)
        }
        "nvnVertexAttribStateSetFormat" => {
            if x[2] >= 1 << 19 {
                return Err(Error::Argument);
            }
            field(0, 8, x[1]);
            field(8, 19, x[2]);
            (4, None)
        }
        "nvnVertexAttribStateSetStreamIndex" => {
            field(27, 5, x[1]);
            (4, None)
        }
        "nvnVertexStreamStateSetStride" => {
            field(0, 32, x[1]);
            (8, None)
        }
        "nvnVertexStreamStateSetDivisor" => {
            field(32, 32, x[1]);
            (8, None)
        }
        _ => return Err(Error::Unsupported(name.into())),
    };
    match default {
        Some(value) => memory.write(x[0], &value.to_le_bytes()[..size]),
        None => memory.update_scalar(x[0], size, |value| (value & !clear_mask) | bits),
    }
}
