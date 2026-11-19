//! CPU-resident SDK object fields are guest memory, not mutable GPU state.
use super::*;

pub(in crate::graphics) fn invoke(call: &mut Call<'_>, name: &str) -> Result<bool, BootFault> {
    if let Some(op) = name.strip_prefix("nvnTextureView") {
        texture::view::sdk(call, op)?;
        return Ok(true);
    }
    if let Some(op) = name.strip_prefix("nvnTextureBuilder") {
        texture::builder::sdk(call, op)?;
        return Ok(true);
    }
    let x = call.cpu.x;
    let obj = x[0];
    let result = match name {
        "nvnMemoryPoolBuilderSetDefaults" | "nvnBufferBuilderSetDefaults" => {
            call.write(obj, &[0; 32])?;
            None
        }
        "nvnMemoryPoolBuilderSetDevice" | "nvnBufferBuilderSetDevice" => {
            call.write(obj, &x[1].to_le_bytes())?;
            None
        }
        "nvnMemoryPoolBuilderSetFlags" => {
            call.write(add(obj, 24)?, &(x[1] as u32).to_le_bytes())?;
            None
        }
        "nvnMemoryPoolBuilderSetStorage" | "nvnBufferBuilderSetStorage" => {
            let n = if name.starts_with("nvnBuffer") { 4 } else { 3 };
            let bytes: Vec<_> = x[1..n].iter().flat_map(|v| v.to_le_bytes()).collect();
            call.write(add(obj, 8)?, &bytes)?;
            None
        }
        "nvnMemoryPoolBuilderGetDevice" | "nvnBufferBuilderGetDevice" => {
            Some(u64_at(&call.read(obj, 8)?, 0))
        }
        "nvnMemoryPoolBuilderGetMemory"
        | "nvnBufferBuilderGetMemoryPool"
        | "nvnMemoryPoolGetBufferAddress" => Some(u64_at(&call.read(add(obj, 8)?, 8)?, 0)),
        "nvnMemoryPoolBuilderGetSize"
        | "nvnBufferBuilderGetMemoryOffset"
        | "nvnMemoryPoolGetSize" => Some(u64_at(&call.read(add(obj, 16)?, 8)?, 0)),
        "nvnBufferBuilderGetSize" => Some(u64_at(&call.read(add(obj, 24)?, 8)?, 0)),
        "nvnMemoryPoolBuilderGetFlags" | "nvnMemoryPoolGetFlags" => {
            let offset = if name.contains("Builder") { 24 } else { 4 };
            Some(u64::from(u32_at(&call.read(add(obj, offset)?, 4)?, 0)))
        }

        _ => return Ok(false),
    };
    if let Some(value) = result {
        call.cpu.x[0] = value;
    }
    Ok(true)
}
