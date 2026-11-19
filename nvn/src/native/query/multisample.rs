//! Ten-byte ms_st shared with command recording and replay validation.
use super::{Error, Runtime, at};

impl Runtime {
    pub(in crate::native) fn query_multisample(
        &self,
        name: &str,
        cpu: &mut cpu::Cpu,
    ) -> Result<bool, Error> {
        let x = cpu.x;
        if name == "nvnMultisampleStateSetDefaults" {
            self.write(x[0], &[1, 0, 0, 0, 0, 0, 0, 0, 0, 0])?;
            return Ok(true);
        }
        let field = match name {
            "nvnMultisampleStateGetMultisampleEnable" => Some((0, false, true)),
            "nvnMultisampleStateGetSamples" => Some((1, false, false)),
            "nvnMultisampleStateGetAlphaToCoverageEnable" => Some((2, false, true)),
            "nvnMultisampleStateGetRasterSamples" => Some((4, false, false)),
            "nvnMultisampleStateSetMultisampleEnable" => Some((0, true, true)),
            "nvnMultisampleStateSetSamples" => Some((1, true, false)),
            "nvnMultisampleStateSetAlphaToCoverageEnable" => Some((2, true, true)),
            "nvnMultisampleStateSetAlphaToCoverageDither" => Some((3, true, true)),
            "nvnMultisampleStateSetRasterSamples" => Some((4, true, false)),
            "nvnMultisampleStateSetSampleLocationsEnable" => Some((8, true, true)),
            _ => None,
        };
        let Some((offset, setter, boolean)) = field else {
            return Ok(false);
        };
        let address = at(x[0], offset)?;
        if setter {
            if name == "nvnMultisampleStateSetRasterSamples" && x[1] as u32 > 16 {
                return Err(Error::Argument);
            }
            let value = if boolean {
                u8::from(x[1] as u8 != 0)
            } else {
                x[1] as u8
            };
            // Replay consumes all ten bytes and rejects unsupported coverage,
            // programmable locations and multisample counts rather than ignoring them.
            self.write(address, &[value])?;
        } else {
            cpu.x[0] = self.read(address, 1)?[0] as u64;
        }
        Ok(true)
    }
}
