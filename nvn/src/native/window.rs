use super::memory::u64_at;
use super::{Error, Outcome, Runtime};

impl Runtime {
    pub(super) fn window(&self, name: &str, cpu: &mut cpu::Cpu) -> Result<Outcome, Error> {
        let x = cpu.x;
        let at = |offset| x[0].checked_add(offset).ok_or(Error::Argument);
        match name {
            "nvnWindowBuilderSetDefaults" => {
                let device = self.read(x[0], 8)?;
                let mut bytes = vec![0; 64];
                bytes[..8].copy_from_slice(&device);
                bytes[20..24].copy_from_slice(&1u32.to_le_bytes());
                self.write(x[0], &bytes)?;
            }
            "nvnWindowBuilderSetDevice" => self.write(x[0], &x[1].to_le_bytes())?,
            "nvnWindowBuilderSetNativeWindow" => self.write(at(8)?, &x[1].to_le_bytes())?,
            "nvnWindowBuilderSetTextures" => {
                let count = usize::try_from(x[1] as i32)
                    .ok()
                    .filter(|&n| n <= 4)
                    .ok_or(Error::Argument)?;
                let textures = self.read(x[2], count * 8)?;
                for bytes in textures.chunks_exact(8) {
                    self.texture_serial(u64::from_le_bytes(bytes.try_into().unwrap()))?;
                }
                self.write(at(16)?, &(count as u32).to_le_bytes())?;
                self.write(at(32)?, &textures)?;
            }
            "nvnWindowBuilderSetNumActiveTextures" => {
                if !(2..=4).contains(&x[1]) {
                    return Err(Error::Argument);
                }
                self.write(at(24)?, &(x[1] as u32).to_le_bytes())?;
            }
            "nvnWindowBuilderSetPresentInterval" => {
                self.write(at(20)?, &(x[1] as u32).to_le_bytes())?
            }
            "nvnWindowInitialize" => {
                let builder = self.read(x[1], 64)?;
                let count = u32::from_le_bytes(builder[16..20].try_into().unwrap());
                let active = u32::from_le_bytes(builder[24..28].try_into().unwrap());
                let active = if active == 0 { count } else { active };
                if !(2..=4).contains(&count) || !(2..=count).contains(&active) {
                    return Err(Error::Argument);
                }
                let mut object = vec![0; 160];
                object[..4].copy_from_slice(b"WIND");
                object[8..24].copy_from_slice(&builder[8..24]);
                object[28..32].copy_from_slice(&active.to_le_bytes());
                object[48..80].copy_from_slice(&builder[32..64]);
                self.write(x[0], &object)?;
                cpu.x[0] = 1;
            }
            "nvnWindowFinalize" => self.write(x[0], &[0; 4])?,
            "nvnWindowSetPresentInterval" => self.write(at(20)?, &(x[1] as u32).to_le_bytes())?,
            "nvnWindowSetNumActiveTextures" => {
                let bytes = self.read(x[0], 32)?;
                let count = u32::from_le_bytes(bytes[16..20].try_into().unwrap());
                if x[1] < 2 || x[1] > u64::from(count) {
                    return Err(Error::Argument);
                }
                self.write(at(28)?, &(x[1] as u32).to_le_bytes())?;
            }
            "nvnWindowSetCrop" => {
                let bytes: Vec<_> = x[1..5]
                    .iter()
                    .flat_map(|value| (*value as u32).to_le_bytes())
                    .collect();
                self.write(at(32)?, &bytes)?;
            }
            "nvnWindowAcquireTexture" => {
                let bytes = self.read(x[0], 160)?;
                if &bytes[..4] != b"WIND" {
                    return Err(Error::Object(x[0]));
                }
                let next = u32::from_le_bytes(bytes[24..28].try_into().unwrap());
                let active = u32::from_le_bytes(bytes[28..32].try_into().unwrap());
                if !(2..=4).contains(&active) {
                    return Err(Error::Argument);
                }
                let index = next % active;
                self.texture_serial(u64_at(&bytes, 48 + index as usize * 8))?;
                self.write(x[2], &index.to_le_bytes())?;
                self.write(at(24)?, &next.wrapping_add(1).to_le_bytes())?;
                // Like the reference's copy-based display path, acquisition
                // never waits for logical replay: the queued copy precedes
                // subsequent rendering on this queue and retains its image.
                // Waiting here could deny a CPU event producer its release.
                if x[1] != 0 {
                    self.write(x[1], &super::queue::sync(3, 0))?;
                }
                cpu.x[0] = 0;
            }
            _ => return Err(Error::Unsupported(name.into())),
        }
        Ok(Outcome::Done)
    }
}
