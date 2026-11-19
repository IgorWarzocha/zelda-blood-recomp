//! Pair a Vulkan device tick with the guest clock without waiting on its queue.
use ash::vk;

pub struct TimestampCalibration {
    pub gpu: u64,
    pub guest: u64,
    pub finished: u64,
}

/// Select the narrowest observed bracket including the driver's deviation.
///
/// # Safety
/// The loaded device must have calibrated timestamps enabled and support the
/// DEVICE time domain.
pub unsafe fn sample(
    device: &ash::ext::calibrated_timestamps::Device,
    now: fn() -> u64,
    hz: u64,
) -> Result<TimestampCalibration, vk::Result> {
    if hz == 0 {
        return Err(vk::Result::ERROR_UNKNOWN);
    }
    let info = [vk::CalibratedTimestampInfoEXT::default().time_domain(vk::TimeDomainEXT::DEVICE)];
    let mut best = None;
    let mut finished = 0;
    for _ in 0..4 {
        let before = now();
        let (gpu, deviation) = unsafe { device.get_calibrated_timestamps(&info) }?;
        let after = now();
        finished = finished.max(after);
        let width = after.checked_sub(before).ok_or(vk::Result::ERROR_UNKNOWN)?;
        let uncertainty =
            u128::from(width) * 1_000_000_000 / u128::from(hz) + u128::from(deviation);
        if best.as_ref().is_none_or(|(old, _, _)| uncertainty < *old) {
            best = Some((uncertainty, gpu[0], before + width / 2));
        }
    }
    let (_, gpu, guest) = best.ok_or(vk::Result::ERROR_UNKNOWN)?;
    Ok(TimestampCalibration {
        gpu,
        guest,
        finished,
    })
}
