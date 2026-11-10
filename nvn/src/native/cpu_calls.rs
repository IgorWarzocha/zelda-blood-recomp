//! Guest-owned NVN value structs and fixed ABI properties need no GPU runtime
//! lock. The same implementation serves both direct CPU and Runtime callers.
use super::{Error, memory::CpuMemory};
use std::sync::Mutex;

/// Execute only CPU-local metadata operations. `false` leaves every other API
/// with its normal resource, recording, ordering and callback owner.
pub fn invoke_cpu(
    memory: &Mutex<::memory::AddressSpace>,
    name: &str,
    cpu: &mut cpu::Cpu,
) -> Result<bool, Error> {
    let memory = CpuMemory(memory);
    if name.starts_with("nvnTextureViewSet") {
        super::texture_view::set_view(&memory, name, cpu)?;
    } else if [
        "nvnBlendStateSet",
        "nvnColorStateSet",
        "nvnChannelMaskStateSet",
        "nvnPolygonStateSet",
        "nvnDepthStencilStateSet",
        "nvnVertexAttribStateSet",
        "nvnVertexStreamStateSet",
    ]
    .iter()
    .any(|prefix| name.starts_with(prefix))
    {
        super::state::set_state(&memory, name, cpu)?;
    } else if name == "nvnDeviceGetInteger" {
        super::device::get_integer(&memory, cpu)?;
    } else {
        return Ok(false);
    }
    Ok(true)
}
