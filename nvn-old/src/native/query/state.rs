//! Packed fields mirror native/state.rs and the guest's by-value ABI.
use super::{Error, Runtime};

impl Runtime {
    pub(in crate::native) fn query_state(
        &self,
        name: &str,
        cpu: &mut cpu::Cpu,
    ) -> Result<bool, Error> {
        let x = cpu.x;
        let scalar = match name {
            "nvnBlendStateGetBlendTarget" => Some((8, 0, 3)),
            "nvnColorStateGetLogicOp" => Some((4, 8, 4)),
            "nvnColorStateGetAlphaTest" => Some((4, 12, 4)),
            "nvnPolygonStateGetCullFace" => Some((4, 0, 2)),
            "nvnPolygonStateGetFrontFace" => Some((4, 2, 1)),
            "nvnPolygonStateGetPolygonMode" => Some((4, 3, 2)),
            "nvnPolygonStateGetPolygonOffsetEnables" => Some((4, 5, 3)),
            "nvnDepthStencilStateGetDepthTestEnable" => Some((8, 0, 1)),
            "nvnDepthStencilStateGetDepthWriteEnable" => Some((8, 1, 1)),
            "nvnDepthStencilStateGetDepthFunc" => Some((8, 2, 4)),
            "nvnDepthStencilStateGetStencilTestEnable" => Some((8, 6, 1)),
            "nvnDepthStencilStateGetStencilFunc" => {
                Some((8, if x[1] as u32 == 2 { 11 } else { 7 }, 4))
            }
            "nvnVertexAttribStateGetStreamIndex" => Some((4, 27, 5)),
            "nvnVertexStreamStateGetStride" => Some((8, 0, 32)),
            "nvnVertexStreamStateGetDivisor" => Some((8, 32, 32)),
            _ => None,
        };
        if let Some((size, shift, width)) = scalar {
            let value = self.query_state_word(x[0], size)?;
            cpu.x[0] = (value >> shift) & ((1u64 << width) - 1);
            return Ok(true);
        }
        let size = match name {
            "nvnColorStateGetBlendEnable"
            | "nvnChannelMaskStateGetChannelMask"
            | "nvnVertexAttribStateGetFormat" => 4,
            "nvnBlendStateGetBlendFunc"
            | "nvnBlendStateGetBlendEquation"
            | "nvnDepthStencilStateGetStencilOp" => 8,
            _ => return Ok(false),
        };
        let value = self.query_state_word(x[0], size)?;
        match name {
            "nvnColorStateGetBlendEnable" => {
                let i = x[1] as u32 as i32;
                cpu.x[0] = u64::from((0..8).contains(&i) && (value >> i & 1) != 0);
            }
            "nvnChannelMaskStateGetChannelMask" => {
                let i = x[1] as u32 as i32;
                let mask = if (0..8).contains(&i) {
                    value >> (4 * i)
                } else {
                    0
                };
                // NVNboolean is a byte, unlike enum and integer out parameters.
                for k in 0..4 {
                    self.write(x[k + 2], &[(mask >> k & 1) as u8])?;
                }
            }
            "nvnBlendStateGetBlendFunc" => {
                for (i, shift) in [3, 10, 17, 24].into_iter().enumerate() {
                    self.write(x[i + 1], &((value >> shift & 127) as u32).to_le_bytes())?;
                }
            }
            "nvnBlendStateGetBlendEquation" => {
                for (i, shift) in [31, 34].into_iter().enumerate() {
                    self.write(x[i + 1], &((value >> shift & 7) as u32).to_le_bytes())?;
                }
            }
            "nvnDepthStencilStateGetStencilOp" => {
                let base = if x[1] as u32 == 2 { 27 } else { 15 };
                for i in 0..3 {
                    self.write(
                        x[i + 2],
                        &((value >> (base + i * 4) & 15) as u32).to_le_bytes(),
                    )?;
                }
            }
            "nvnVertexAttribStateGetFormat" => {
                self.write(x[1], &(value as u32 & 255).to_le_bytes())?;
                self.write(x[2], &((value >> 8) & ((1 << 19) - 1)).to_le_bytes())?;
            }
            _ => unreachable!(),
        }
        Ok(true)
    }

    fn query_state_word(&self, address: u64, size: usize) -> Result<u64, Error> {
        let bytes = self.read(address, size)?;
        let mut word = [0; 8];
        word[..size].copy_from_slice(&bytes);
        Ok(u64::from_le_bytes(word))
    }
}
