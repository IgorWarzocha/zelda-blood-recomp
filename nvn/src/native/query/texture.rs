use super::super::{texture, texture_layout};
use super::{Error, Runtime, wide, word};

impl Runtime {
    pub(in crate::native) fn query_texture(
        &self,
        name: &str,
        cpu: &mut cpu::Cpu,
    ) -> Result<bool, Error> {
        let (builder, op) = if let Some(op) = name.strip_prefix("nvnTextureBuilder") {
            (true, op)
        } else if let Some(op) = name.strip_prefix("nvnTexture") {
            (false, op)
        } else {
            return Ok(false);
        };
        if !matches!(
            op,
            "GetDevice"
                | "GetTarget"
                | "GetFormat"
                | "GetFlags"
                | "GetSamples"
                | "GetWidth"
                | "GetHeight"
                | "GetDepth"
                | "GetLevels"
                | "GetStride"
                | "GetSwizzle"
                | "GetDepthStencilMode"
                | "GetRawStorageClass"
                | "GetZCullStorageSize"
                | "GetMemoryPool"
                | "GetMemoryOffset"
                | "GetPackagedTextureData"
                | "GetDebugID"
                | "GetViewOffset"
                | "Compare"
        ) || (!builder && matches!(op, "GetDevice" | "GetPackagedTextureData"))
            || (builder && matches!(op, "GetDebugID" | "Compare"))
        {
            return Ok(false);
        }
        let x = cpu.x;
        let b = self.read(x[0], if builder { 88 } else { 128 })?;
        if !builder {
            self.texture_serial(x[0])?;
        }
        let base = if builder { 8 } else { 4 };
        let field = match op {
            "GetTarget" => Some(0),
            "GetFormat" => Some(4),
            "GetFlags" => Some(8),
            "GetSamples" => Some(12),
            "GetWidth" => Some(16),
            "GetHeight" => Some(20),
            "GetDepth" => Some(24),
            "GetLevels" => Some(28),
            "GetStride" => Some(32),
            _ => None,
        };
        if let Some(offset) = field {
            cpu.x[0] = word(&b, base + offset) as u64;
            return Ok(true);
        }
        match op {
            // Opaque class 1 names byte-addressed native texture backing in
            // the working reference, not a Tegra memory kind.
            "GetRawStorageClass" => cpu.x[0] = 1,
            // Vulkan maintains depth-cull metadata; the guest owns no cache.
            "GetZCullStorageSize" => cpu.x[0] = 0,
            "GetDevice" => cpu.x[0] = wide(&b, 0),
            "GetMemoryPool" => cpu.x[0] = wide(&b, if builder { 48 } else { 104 }),
            "GetMemoryOffset" => cpu.x[0] = wide(&b, if builder { 56 } else { 112 }),
            "GetPackagedTextureData" => cpu.x[0] = wide(&b, 80),
            "GetDebugID" => cpu.x[0] = wide(&b, 120),
            // Builder defaults are depth-only; stencil is a view override.
            "GetDepthStencilMode" => cpu.x[0] = 0,
            "GetSwizzle" => {
                let packed = word(&b, base + 36);
                for i in 0..4 {
                    self.write(x[i + 1], &((packed >> (8 + i * 3)) & 7).to_le_bytes())?;
                }
            }
            "Compare" => {
                self.texture_serial(x[1])?;
                let other = self.read(x[1], 128)?;
                cpu.x[0] = u64::from(b[4..44] == other[4..44] && b[96..104] == other[96..104]);
            }
            "GetViewOffset" => {
                let Some(view) = self.read_view(x[1])? else {
                    cpu.x[0] = 0;
                    return Ok(true);
                };
                let desc = texture::description(&b[base..base + 40]);
                let layout = texture_layout::layout(&desc)
                    .map_err(|e| Error::Unsupported(format!("texture layout: {e:?}")))?;
                let mut offset = 0u64;
                if view.set_levels {
                    offset = texture_layout::level_offset(&desc, view.base_level as u32)
                        .map_err(|e| Error::Unsupported(format!("texture level: {e:?}")))?;
                }
                if view.set_layers {
                    offset = offset
                        .checked_add(
                            layout
                                .layer_size
                                .checked_mul(view.min_layer as u64)
                                .ok_or(Error::Argument)?,
                        )
                        .ok_or(Error::Argument)?;
                }
                cpu.x[0] = offset;
            }
            _ => unreachable!(),
        }
        Ok(true)
    }
}
