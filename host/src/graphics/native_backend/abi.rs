//! Fixed NVN SDK device ABI. Builder fields live in guest RAM and survive copies.
use super::{BootFault, Call, fault};

pub(super) fn invoke(name: &str, call: &mut Call<'_>) -> Result<bool, BootFault> {
    let [object, arg, arg2] = call.cpu.x[..3].try_into().unwrap();
    let result = match name {
        "nvnDeviceBuilderSetDefaults" => {
            call.write(object, &0u32.to_le_bytes())?;
            None
        }
        "nvnDeviceBuilderSetFlags" => {
            call.write(object, &(arg as u32).to_le_bytes())?;
            None
        }
        "nvnDeviceBuilderGetFlags" => Some(u64::from(u32::from_le_bytes(call.read_array(object)?))),
        "nvnDeviceGetInteger" => {
            // These logical-device properties also work before initialization.
            let value = property(arg as u32).ok_or_else(|| {
                fault(format_args!(
                    "unknown NVN device property {:#x}",
                    arg as u32
                ))
            })?;
            call.write(arg2, &value.to_le_bytes())?;
            None
        }
        "nvnDeviceGetCurrentTimestampInNanoseconds" | "nvnDeviceGetTimestampInNanoseconds" => {
            let ticks = if name == "nvnDeviceGetCurrentTimestampInNanoseconds" {
                crate::ticks::now()
            } else {
                let data = call.observe_array::<16>(arg)?;
                u64::from_le_bytes(data[8..].try_into().unwrap())
            };
            Some(
                u64::try_from(u128::from(ticks) * 1_000_000_000 / u128::from(crate::ticks::HZ))
                    .unwrap_or(u64::MAX),
            )
        }
        "nvnDeviceIsExternalDebuggerAttached" => Some(0),
        // NVN allows fast-clear registration to fail; the guest still issues
        // ordinary clears and the native driver chooses its own compression state.
        "nvnDeviceRegisterFastClearColor"
        | "nvnDeviceRegisterFastClearColori"
        | "nvnDeviceRegisterFastClearColorui"
        | "nvnDeviceRegisterFastClearColorIndex"
        | "nvnDeviceRegisterFastClearColoriIndex"
        | "nvnDeviceRegisterFastClearColoruiIndex"
        | "nvnDeviceRegisterFastClearDepth"
        | "nvnDeviceRegisterFastClearStencil" => Some(0),
        _ => return Ok(false),
    };
    if let Some(result) = result {
        call.cpu.x[0] = result;
    }
    Ok(true)
}

fn property(selector: u32) -> Option<i32> {
    // NVN 231 property IDs and values from the working game ABI. These describe
    // its logical device, not the Vulkan implementation's numeric enums.
    const VALUES: &[i32] = &[
        231, 40, 14, 65536, 256, 8, 16, 4, 16, 32, 16, 4, 4, 4, 16, 32, 32, 256, 256, 4, 8, 512,
        256, 2, 256, 4096, 131072, 16, 1536, 1024, 64, 1536, 65535, 65535, 65535, 8, 1048576, 4096,
        16, 4096, 1, 1, 1, 262144, 15, 2048, 1, 1, 14, 5, 1, 8, 8, 4, 32, 128, 32, 128, 65536, 1,
        4, 16384, 134217728, 2048, 16384, 16384, 1, 1, 1, 1, 5, 1, 1, 1, 1, 1, 1, 16, 1024, 32,
        4096, 65536, 65536, 256, 16384, 262144, 4096, 1, 4, 2, 0, 4096, 16384, 4096, 128,
    ];
    if selector == 0x67 {
        Some(256)
    } else {
        VALUES.get(selector as usize).copied()
    }
}
