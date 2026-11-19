use super::{Error, Outcome, Runtime};

impl Runtime {
    pub(super) fn sampler(&self, name: &str, cpu: &mut cpu::Cpu) -> Result<Outcome, Error> {
        let x = cpu.x;
        let address = x[0];
        let add = |offset| address.checked_add(offset).ok_or(Error::Argument);
        match name {
            "nvnSamplerBuilderSetDefaults" => {
                let device = self.read(address, 8)?;
                let mut bytes = vec![0; 56];
                bytes[..8].copy_from_slice(&device);
                bytes[8..16].copy_from_slice(&[4, 1, 1, 1, 1, 0, 2, 0]);
                bytes[16..20].copy_from_slice(&(-1000f32).to_le_bytes());
                bytes[20..24].copy_from_slice(&1000f32.to_le_bytes());
                bytes[28..32].copy_from_slice(&1f32.to_le_bytes());
                self.write(address, &bytes)?;
            }
            "nvnSamplerBuilderSetDevice" => self.write(address, &x[1].to_le_bytes())?,
            "nvnSamplerBuilderSetMinMagFilter" => self.write(add(8)?, &[x[1] as u8, x[2] as u8])?,
            "nvnSamplerBuilderSetWrapMode" => {
                self.write(add(10)?, &[x[1] as u8, x[2] as u8, x[3] as u8])?
            }
            "nvnSamplerBuilderSetCompare" => self.write(add(13)?, &[x[1] as u8, x[2] as u8])?,
            "nvnSamplerBuilderSetReductionFilter" => {
                if x[1] > 2 {
                    return Err(Error::Argument);
                }
                self.write(add(15)?, &[x[1] as u8])?;
            }
            "nvnSamplerBuilderSetLodClamp" => {
                self.write(add(16)?, &(cpu.v[0] as u32).to_le_bytes())?;
                self.write(add(20)?, &(cpu.v[1] as u32).to_le_bytes())?;
            }
            "nvnSamplerBuilderSetLodBias" => {
                self.write(add(24)?, &(cpu.v[0] as u32).to_le_bytes())?
            }
            "nvnSamplerBuilderSetMaxAnisotropy" => {
                self.write(add(28)?, &(cpu.v[0] as u32).to_le_bytes())?
            }
            "nvnSamplerBuilderSetBorderColor" => self.write(add(32)?, &self.read(x[1], 16)?)?,
            "nvnSamplerBuilderSetLodSnap" => {
                self.write(add(48)?, &(cpu.v[0] as u32).to_le_bytes())?
            }
            "nvnSamplerInitialize" => {
                let parameters = self.read(x[1].checked_add(8).ok_or(Error::Argument)?, 44)?;
                let mut bytes = b"SMP\0".to_vec();
                bytes.extend_from_slice(&parameters);
                self.write(address, &bytes)?;
                cpu.x[0] = 1;
            }
            "nvnSamplerFinalize" => self.write(address, &[0; 4])?,
            _ => return Err(Error::Unsupported(name.into())),
        }
        Ok(Outcome::Done)
    }
}
