//! Convert actual queued timestamp queries into the installed guest clock.
//! Calibration happens after physical proof, never by waiting in replay.
use super::super::submission::DeviceLifetime;
use super::{GameRenderer, commands::CounterClock};
use crate::Error;
use ash::vk;

#[derive(Clone, Copy)]
pub(super) struct Clock {
    bits: u32,
    period_ns: f64,
}

pub(super) struct Calibration {
    reference_gpu: u64,
    reference_guest: u64,
    finished: u64,
}
impl Calibration {
    pub fn read(owner: &DeviceLifetime, clock: CounterClock) -> Result<Self, Error> {
        let calibration = ash::ext::calibrated_timestamps::Device::new(
            owner.loaded.instance(),
            &owner.logical.device,
        );
        let sample = unsafe {
            crate::timestamp_calibration::sample(&calibration, clock.now, clock.frequency)
        }
        .map_err(|_| Error::Device)?;
        Ok(Self {
            reference_gpu: sample.gpu,
            reference_guest: sample.guest,
            finished: sample.finished,
        })
    }

    pub fn convert(
        &self,
        device: Clock,
        guest: CounterClock,
        started: u64,
        raw: u64,
    ) -> Result<u64, Error> {
        // Delayed replay/completion cannot silently guess a narrow-clock wrap.
        let half_wrap_ns = 2.0f64.powi(device.bits as i32 - 1) * device.period_ns;
        let elapsed_ns = self.finished.checked_sub(started).ok_or(Error::Device)? as f64
            * 1_000_000_000.0
            / guest.frequency as f64;
        if elapsed_ns >= half_wrap_ns {
            return Err(Error::Unsupported);
        }
        let mask = u64::MAX >> (64 - device.bits);
        let delta = raw.wrapping_sub(self.reference_gpu) & mask;
        let signed = if delta & (1u64 << (device.bits - 1)) != 0 {
            i128::from(delta) - (1i128 << device.bits)
        } else {
            i128::from(delta)
        };
        // Subtract before floating-point conversion to preserve low tick bits.
        let guest_delta =
            (signed as f64 * device.period_ns * guest.frequency as f64 / 1_000_000_000.0).round();
        if !guest_delta.is_finite() {
            return Err(Error::Device);
        }
        u64::try_from(i128::from(self.reference_guest) + guest_delta as i128)
            .map_err(|_| Error::Device)
    }
}

impl GameRenderer {
    pub(super) fn initialize_timestamp(&mut self) -> Result<(), Error> {
        if self.counters.clock.is_some() {
            return Ok(());
        }
        if !self.logical.calibrated_timestamps {
            return Err(Error::Unsupported);
        }
        let instance = self.loaded.instance();
        let families =
            unsafe { instance.get_physical_device_queue_family_properties(self.adapter.physical) };
        let bits = families
            .get(self.adapter.family as usize)
            .ok_or(Error::Device)?
            .timestamp_valid_bits;
        let period_ns = f64::from(
            unsafe { instance.get_physical_device_properties(self.adapter.physical) }
                .limits
                .timestamp_period,
        );
        if !(1..=64).contains(&bits) || !period_ns.is_finite() || period_ns <= 0.0 {
            return Err(Error::Unsupported);
        }
        let calibration =
            ash::ext::calibrated_timestamps::Instance::new(self.loaded.entry(), instance);
        let domains = unsafe {
            calibration.get_physical_device_calibrateable_time_domains(self.adapter.physical)
        }
        .map_err(|_| Error::Unsupported)?;
        if !domains.contains(&vk::TimeDomainEXT::DEVICE) {
            return Err(Error::Unsupported);
        }
        self.counters.clock = Some(Clock { bits, period_ns });
        Ok(())
    }
}
