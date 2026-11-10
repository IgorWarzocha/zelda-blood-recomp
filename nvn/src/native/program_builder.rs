use super::{Error, Outcome, Runtime};

impl Runtime {
    pub(super) fn program_builder(
        &mut self,
        name: &str,
        cpu: &mut cpu::Cpu,
    ) -> Result<Outcome, Error> {
        let x = cpu.x;
        let at = |offset| x[0].checked_add(offset).ok_or(Error::Argument);
        match name {
            "nvnProgramBuilderSetDefaults" => {
                let previous = self.read(x[0], 112)?;
                let mut bytes = vec![0; 112];
                bytes[..4].copy_from_slice(b"2NBP");
                if &previous[..4] == b"2NBP" {
                    bytes[8..16].copy_from_slice(&previous[8..16]);
                }
                self.write(x[0], &bytes)?;
            }
            "nvnProgramBuilderSetDevice" => self.write(at(8)?, &x[1].to_le_bytes())?,
            "nvnProgramBuilderGetDevice" => {
                cpu.x[0] = super::memory::u64_at(&self.read(x[0], 16)?, 8)
            }
            "nvnProgramBuilderSetShaders" => {
                let count = usize::try_from(x[1] as i32)
                    .ok()
                    .filter(|&n| n <= 6)
                    .ok_or(Error::Argument)?;
                let descriptors = self.shader_data(x[2], count, false)?;
                self.write(at(4)?, &(count as u32).to_le_bytes())?;
                self.write(at(16)?, &descriptors)?;
            }
            "nvnProgramBuilderGetShaderCount" => {
                cpu.x[0] = u64::from(u32::from_le_bytes(
                    self.read(at(4)?, 4)?.try_into().unwrap(),
                ))
            }
            "nvnProgramInitializeFromBuilder" => {
                let builder = self.read(x[1], 112)?;
                if &builder[..4] != b"2NBP" {
                    return Err(Error::Object(x[1]));
                }
                let count = u32::from_le_bytes(builder[4..8].try_into().unwrap()) as usize;
                if count > 6 {
                    return Err(Error::Argument);
                }
                self.set_program(x[0], &builder[16..16 + count * 16])?;
                cpu.x[0] = 1;
            }
            _ => return Err(Error::Unsupported(name.into())),
        }
        Ok(Outcome::Done)
    }
}
