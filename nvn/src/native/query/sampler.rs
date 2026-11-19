use super::{Error, Runtime, at, wide, word};

impl Runtime {
    pub(in crate::native) fn query_sampler(
        &self,
        name: &str,
        cpu: &mut cpu::Cpu,
    ) -> Result<bool, Error> {
        let (builder, op) = if let Some(op) = name.strip_prefix("nvnSamplerBuilder") {
            (true, op)
        } else if let Some(op) = name.strip_prefix("nvnSampler") {
            (false, op)
        } else {
            return Ok(false);
        };
        if !matches!(
            op,
            "GetDevice"
                | "GetMinMagFilter"
                | "GetWrapMode"
                | "GetCompare"
                | "GetLodClamp"
                | "GetLodBias"
                | "GetMaxAnisotropy"
                | "GetLodSnap"
                | "GetReductionFilter"
                | "GetBorderColor"
                | "GetBorderColori"
                | "GetBorderColorui"
                | "Compare"
                | "GetDebugID"
                | "SetBorderColori"
                | "SetBorderColorui"
        ) || (!builder && matches!(op, "GetDevice" | "SetBorderColori" | "SetBorderColorui"))
            || (builder && matches!(op, "Compare" | "GetDebugID"))
        {
            return Ok(false);
        }
        let x = cpu.x;
        let b = self.read(x[0], if builder { 56 } else { 48 })?;
        if !builder && &b[..4] != b"SMP\0" {
            return Err(Error::Object(x[0]));
        }
        let p = &b[if builder { 8 } else { 4 }..];
        match op {
            "GetDevice" => cpu.x[0] = wide(&b, 0),
            "GetDebugID" => cpu.x[0] = x[0],
            "Compare" => {
                let other = self.read(x[1], 48)?;
                if &other[..4] != b"SMP\0" {
                    return Err(Error::Object(x[1]));
                }
                cpu.x[0] = u64::from(p[..44] == other[4..48]);
            }
            "GetReductionFilter" => cpu.x[0] = p[7] as u64,
            "GetLodBias" | "GetMaxAnisotropy" | "GetLodSnap" => {
                let offset = match op {
                    "GetLodBias" => 16,
                    "GetMaxAnisotropy" => 20,
                    _ => 40,
                };
                cpu.v[0] = word(p, offset) as u128;
            }
            "GetMinMagFilter" | "GetWrapMode" | "GetCompare" => {
                let (offset, count) = match op {
                    "GetMinMagFilter" => (0, 2),
                    "GetWrapMode" => (2, 3),
                    _ => (5, 2),
                };
                for i in 0..count {
                    self.write(x[1 + i], &(p[offset + i] as u32).to_le_bytes())?;
                }
            }
            "GetLodClamp" => {
                self.write(x[1], &p[8..12])?;
                self.write(x[2], &p[12..16])?;
            }
            "SetBorderColori" | "SetBorderColorui" => {
                let source = self.read(x[1], 16)?;
                let mut bytes = [0; 16];
                for i in 0..4 {
                    let v = word(&source, i * 4);
                    let f = if op == "SetBorderColori" {
                        v as i32 as f32
                    } else {
                        v as f32
                    };
                    bytes[i * 4..i * 4 + 4].copy_from_slice(&f.to_le_bytes());
                }
                // Same float border storage consumed by replay/images.rs.
                self.write(at(x[0], 32)?, &bytes)?;
            }
            "GetBorderColor" => self.write(x[1], &p[24..40])?,
            "GetBorderColori" | "GetBorderColorui" => {
                let mut bytes = [0; 16];
                for i in 0..4 {
                    let f = f32::from_bits(word(p, 24 + i * 4));
                    // C float-to-int is undefined outside the destination range.
                    // Reject it rather than manufacture a saturated answer.
                    let value = if op == "GetBorderColori" {
                        if !f.is_finite() || !(-2147483648.0..2147483648.0).contains(&(f as f64)) {
                            return Err(Error::Argument);
                        }
                        (f as i32) as u32
                    } else {
                        if !f.is_finite() || !(0.0..4294967296.0).contains(&(f as f64)) {
                            return Err(Error::Argument);
                        }
                        f as u32
                    };
                    bytes[i * 4..i * 4 + 4].copy_from_slice(&value.to_le_bytes());
                }
                self.write(x[1], &bytes)?;
            }
            _ => unreachable!(),
        }
        Ok(true)
    }
}
