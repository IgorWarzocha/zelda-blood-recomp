use super::{Error, Runtime, wide, word};

impl Runtime {
    pub(in crate::native) fn query_window(
        &self,
        name: &str,
        cpu: &mut cpu::Cpu,
    ) -> Result<bool, Error> {
        let (builder, op) = if let Some(op) = name.strip_prefix("nvnWindowBuilder") {
            (true, op)
        } else if let Some(op) = name.strip_prefix("nvnWindow") {
            (false, op)
        } else {
            return Ok(false);
        };
        if !matches!(
            op,
            "GetDevice"
                | "GetNativeWindow"
                | "GetPresentInterval"
                | "GetNumTextures"
                | "GetNumActiveTextures"
                | "GetTexture"
                | "GetCrop"
        ) || (!builder && matches!(op, "GetDevice" | "GetTexture"))
            || (builder && op == "GetCrop")
        {
            return Ok(false);
        }
        let x = cpu.x;
        let b = self.read(x[0], if builder { 64 } else { 160 })?;
        if !builder && &b[..4] != b"WIND" {
            return Err(Error::Object(x[0]));
        }
        match op {
            "GetDevice" => cpu.x[0] = wide(&b, 0),
            "GetNativeWindow" => cpu.x[0] = wide(&b, 8),
            "GetPresentInterval" => cpu.x[0] = word(&b, 20) as u64,
            "GetNumTextures" => cpu.x[0] = word(&b, 16) as u64,
            "GetNumActiveTextures" => {
                let active = word(&b, if builder { 24 } else { 28 });
                cpu.x[0] = if active == 0 { word(&b, 16) } else { active } as u64;
            }
            "GetTexture" => {
                let i = x[1] as u32 as i32;
                cpu.x[0] = if i >= 0 && i < 4 && i < word(&b, 16) as i32 {
                    wide(&b, 32 + i as usize * 8)
                } else {
                    0
                };
            }
            "GetCrop" => {
                let mut crop = b[32..48].to_vec();
                if word(&b, 40) == 0 && word(&b, 44) == 0 && word(&b, 16) != 0 {
                    let address = wide(&b, 48);
                    self.texture_serial(address)?;
                    let texture = self.read(address, 44)?;
                    crop[..8].fill(0);
                    crop[8..12].copy_from_slice(&texture[20..24]);
                    crop[12..16].copy_from_slice(&texture[24..28]);
                }
                self.write(x[1], &crop)?;
            }
            _ => unreachable!(),
        }
        Ok(true)
    }
}
