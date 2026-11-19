//! Guest-owned pool ABI values, independent of pool storage and renderer loans.
use super::super::{
    Error,
    memory::{CpuMemory, u64_at},
};

pub(in crate::native) fn operand(name: &str) -> Option<(u64, u64)> {
    Some(match name {
        "nvnMemoryPoolBuilderSetDefaults" => (0, 32),
        "nvnMemoryPoolBuilderSetDevice" | "nvnMemoryPoolBuilderGetDevice" => (0, 8),
        "nvnMemoryPoolBuilderSetStorage" => (8, 16),
        "nvnMemoryPoolBuilderSetFlags" | "nvnMemoryPoolBuilderGetFlags" => (24, 4),
        "nvnMemoryPoolBuilderGetMemory" => (0, 16),
        "nvnMemoryPoolBuilderGetSize" => (0, 24),
        "nvnMemoryPoolGetBufferAddress" => (8, 8),
        "nvnMemoryPoolGetSize" => (16, 8),
        "nvnMemoryPoolGetFlags" => (4, 4),
        _ => return None,
    })
}

pub(in crate::native) fn invoke(
    memory: &CpuMemory<'_>,
    name: &str,
    cpu: &mut cpu::Cpu,
) -> Result<bool, Error> {
    let object = cpu.x[0];
    let Some((offset, _)) = operand(name) else {
        return Ok(false);
    };
    let address = object.checked_add(offset).ok_or(Error::Argument)?;
    let result = match name {
        "nvnMemoryPoolBuilderSetDefaults" => {
            memory.write(address, &[0; 32])?;
            None
        }
        "nvnMemoryPoolBuilderSetDevice" => {
            memory.write(address, &cpu.x[1].to_le_bytes())?;
            None
        }
        "nvnMemoryPoolBuilderSetStorage" => {
            let mut bytes = [0; 16];
            bytes[..8].copy_from_slice(&cpu.x[1].to_le_bytes());
            bytes[8..].copy_from_slice(&cpu.x[2].to_le_bytes());
            memory.write(address, &bytes)?;
            None
        }
        "nvnMemoryPoolBuilderSetFlags" => {
            memory.write(address, &(cpu.x[1] as u32).to_le_bytes())?;
            None
        }
        "nvnMemoryPoolBuilderGetDevice" => Some(u64_at(&memory.read(address, 8)?, 0)),
        "nvnMemoryPoolBuilderGetMemory" => Some(u64_at(&memory.read(address, 16)?, 8)),
        "nvnMemoryPoolBuilderGetSize" => Some(u64_at(&memory.read(address, 24)?, 16)),
        "nvnMemoryPoolBuilderGetFlags" | "nvnMemoryPoolGetFlags" => Some(u64::from(
            u32::from_le_bytes(memory.read(address, 4)?.try_into().unwrap()),
        )),
        // This ABI accessor also accepts a zero-initialized embedded pool.
        // Storage consumers, not this field read, require catalogue membership.
        "nvnMemoryPoolGetBufferAddress" | "nvnMemoryPoolGetSize" => {
            Some(u64_at(&memory.read(address, 8)?, 0))
        }
        _ => unreachable!("pool value operand and implementation agree"),
    };
    if let Some(result) = result {
        cpu.x[0] = result;
    }
    Ok(true)
}
