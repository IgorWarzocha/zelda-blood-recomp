use super::*;

pub(super) fn description(bytes: &[u8]) -> TexDesc {
    TexDesc {
        target: u32_at(bytes, 0),
        format: u32_at(bytes, 4),
        flags: u32_at(bytes, 8),
        samples: u32_at(bytes, 12),
        width: u32_at(bytes, 16),
        height: u32_at(bytes, 20),
        depth: u32_at(bytes, 24),
        levels: u32_at(bytes, 28),
        stride: u32_at(bytes, 32),
        packaged: bytes[36],
    }
}

pub(super) fn selectors(bytes: &[u8]) -> [u8; 4] {
    let bits = u32_at(bytes, 36);
    std::array::from_fn(|i| ((bits >> (8 + i * 3)) & 7) as u8)
}

pub(in crate::graphics::guest_memory) fn sdk(
    call: &mut Call<'_>,
    op: &str,
) -> Result<(), BootFault> {
    let x = call.cpu.x;
    let a = x[0];
    let field = match op.trim_start_matches("Set").trim_start_matches("Get") {
        "Target" => Some(8),
        "Format" => Some(12),
        "Flags" => Some(16),
        "Samples" => Some(20),
        "Width" => Some(24),
        "Height" => Some(28),
        "Depth" => Some(32),
        "Levels" => Some(36),
        "Stride" => Some(40),
        _ => None,
    };
    if let Some(n) = field {
        let field = add(a, n)?;
        if op.starts_with("Set") {
            call.write(field, &(x[1] as u32).to_le_bytes())?;
        } else {
            call.cpu.x[0] = u64::from(u32_at(&call.read(field, 4)?, 0));
        }
        return Ok(());
    }
    match op {
        "SetDefaults" => {
            let mut bytes = [0; 88];
            bytes[..8].copy_from_slice(&call.read(a, 8)?);
            for offset in [8, 24, 28, 32, 36] {
                put32(&mut bytes, offset, 1);
            }
            put32(&mut bytes, 44, 2 << 8 | 3 << 11 | 4 << 14 | 5 << 17);
            call.write(a, &bytes)?;
        }
        "SetDevice" => call.write(a, &x[1].to_le_bytes())?,
        "SetDepthStencilMode" if x[1] < 2 => call.write(add(a, 73)?, &[x[1] as u8])?,
        "SetSwizzle" => {
            let s = view::get_swizzle(&x[1..5])?;
            let offset = add(a, 44)?;
            let old = u32_at(&call.read(offset, 4)?, 0);
            let updated = s
                .into_iter()
                .enumerate()
                .fold(old & !0x000f_ff00, |bits, (i, v)| {
                    bits | u32::from(v) << (8 + 3 * i)
                });
            call.write(offset, &updated.to_le_bytes())?;
        }
        "SetSize1D" | "SetSize2D" | "SetSize3D" => {
            let mut size = [0; 12];
            put32(&mut size, 0, x[1] as u32);
            put32(
                &mut size,
                4,
                if op.ends_with("1D") { 1 } else { x[2] as u32 },
            );
            put32(
                &mut size,
                8,
                if op.ends_with("3D") { x[3] as u32 } else { 1 },
            );
            call.write(add(a, 24)?, &size)?;
        }
        "SetStorage" => {
            let mut bytes = [0; 16];
            put64(&mut bytes, 0, x[1]);
            put64(&mut bytes, 8, x[2]);
            call.write(add(a, 48)?, &bytes)?;
        }
        "SetPackagedTextureData" => call.write(add(a, 80)?, &x[1].to_le_bytes())?,
        "SetPackagedTextureLayout" => {
            let mut bytes = [0u8; 9];
            if x[1] != 0 {
                bytes[0] = 1;
                bytes[1..].copy_from_slice(&call.read(x[1], 8)?);
                if bytes[1] == u8::MAX {
                    return Err(unsupported(
                        "nvnTextureBuilderSetPackagedTextureLayout",
                        "layout 0xff",
                    ));
                }
            }
            call.write(add(a, 64)?, &bytes)?;
            call.write(add(a, 44)?, &[if bytes[0] == 0 { 0 } else { bytes[1] + 1 }])?;
        }
        "GetDevice" | "GetMemoryPool" | "GetMemoryOffset" | "GetPackagedTextureData" => {
            let offset = match op {
                "GetDevice" => 0,
                "GetMemoryPool" => 48,
                "GetMemoryOffset" => 56,
                _ => 80,
            };
            call.cpu.x[0] = u64_at(&call.read(add(a, offset)?, 8)?, 0);
        }
        "GetSwizzle" => {
            let bytes = call.read(add(a, 8)?, 40)?;
            view::put_swizzle(call, &x[1..5], selectors(&bytes))?;
        }
        "GetPackagedTextureLayout" => {
            let b = call.read(add(a, 64)?, 9)?;
            if x[1] != 0 {
                call.write(x[1], &b[1..])?;
            }
            call.cpu.x[0] = b[0].into();
        }
        "GetDepthStencilMode" => call.cpu.x[0] = call.read(add(a, 73)?, 1)?[0].into(),
        "GetStorageSize" | "GetStorageAlignment" | "GetStorageClass" | "GetViewOffset" => {
            let desc = description(&call.read(add(a, 8)?, 40)?);
            let layout = layout::layout(&desc).map_err(fault)?;
            call.cpu.x[0] = match op {
                "GetStorageSize" => layout.size,
                "GetStorageAlignment" => layout.alignment,
                "GetStorageClass" => u64::from(desc.target != 10),
                _ => view::read(call, x[1])?.offset(&desc, &layout)?,
            };
        }
        "GetRawStorageClass" => call.cpu.x[0] = 1,
        "GetZCullStorageSize" => call.cpu.x[0] = 0,
        _ => {
            return Err(unsupported(
                &format!("nvnTextureBuilder{op}"),
                "builder operation",
            ));
        }
    }
    Ok(())
}
