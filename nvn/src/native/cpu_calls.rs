//! Guest-owned NVN value structs and fixed ABI properties need no GPU runtime
//! lock. The same implementation serves both direct CPU and Runtime callers.
use super::{Error, memory::CpuMemory};
use std::sync::Mutex;

/// Direct CPU-value operands, shared by host admission and the lock-free
/// dispatch class. These are ABI spans, not pointer guesses from registers.
pub fn cpu_operand_ranges(name: &str, cpu: &cpu::Cpu) -> Vec<(u64, u64)> {
    match cpu_value_operand(name) {
        Some((register, size)) => vec![(cpu.x[register], size)],
        None if name == "nvnDeviceGetTimestampInNanoseconds" => vec![(cpu.x[1], 16)],
        None => Vec::new(),
    }
}

fn cpu_value_operand(name: &str) -> Option<(usize, u64)> {
    if name.starts_with("nvnTextureViewSet") {
        Some((0, 16))
    } else if [
        "nvnBlendStateSet",
        "nvnDepthStencilStateSet",
        "nvnVertexStreamStateSet",
    ]
    .iter()
    .any(|prefix| name.starts_with(prefix))
    {
        Some((0, 8))
    } else if [
        "nvnColorStateSet",
        "nvnChannelMaskStateSet",
        "nvnPolygonStateSet",
        "nvnVertexAttribStateSet",
    ]
    .iter()
    .any(|prefix| name.starts_with(prefix))
    {
        Some((0, 4))
    } else if name == "nvnDeviceGetInteger" {
        Some((2, 4))
    } else {
        None
    }
}

/// Execute only CPU-local metadata operations. `false` leaves every other API
/// with its normal resource, recording, ordering and callback owner.
pub fn invoke_cpu(
    memory: &Mutex<::memory::AddressSpace>,
    name: &str,
    cpu: &mut cpu::Cpu,
) -> Result<bool, Error> {
    if cpu_value_operand(name).is_none() {
        return Ok(false);
    }
    let memory = CpuMemory(memory);
    if name.starts_with("nvnTextureViewSet") {
        super::texture_view::set_view(&memory, name, cpu)?;
    } else if name == "nvnDeviceGetInteger" {
        super::device::get_integer(&memory, cpu)?;
    } else {
        super::state::set_state(&memory, name, cpu)?;
    }
    Ok(true)
}
