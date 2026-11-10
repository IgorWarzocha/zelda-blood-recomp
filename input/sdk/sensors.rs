//! Real fused samples; absent/disabled sensors report the reference disconnected rest state.

use super::{Error, Operation, wire};
use crate::{MotionFusion, MotionState, RING_LEN, Sampler, clock};
use memory::{AddressSpace, GuestAddr};

#[derive(Default)]
pub(super) struct Sensors {
    running: bool,
}

impl Sensors {
    pub(super) fn call(
        &mut self,
        op: Operation,
        a: [u64; 4],
        memory: &mut AddressSpace,
    ) -> Result<u64, Error> {
        match op {
            Operation::SensorHandles => {
                let style = a[3] as u32;
                let (base, count) = if style & 1 != 0 {
                    (0x20003, 1)
                } else if style & 2 != 0 {
                    (0x20004, 1)
                } else if style & 4 != 0 {
                    (5, 2)
                } else if style & 8 != 0 {
                    (6, 1)
                } else if style & 0x10 != 0 {
                    (0x10007, 1)
                } else if style & 0x20 != 0 {
                    (0x20003, 1)
                } else if style & 0xe80 != 0 {
                    (0, 0)
                } else if style & 0x100 != 0 {
                    (0x20004, 1)
                } else if style & 0x60000040 == 0x40 {
                    (0x20003, 1)
                } else {
                    (0, 0)
                };
                return wire::handles(memory, a[0], a[1] as i32, a[2], base, count);
            }
            Operation::SensorStart => {
                if ours(wire::word(memory, a[0])?) {
                    MotionFusion::gamepad().restart();
                    Sampler::new().start_motion();
                    self.running = true;
                }
            }
            Operation::SensorStop => {
                if ours(wire::word(memory, a[0])?) {
                    self.running = false;
                }
            }
            Operation::SensorZeroDrift => {
                let handle = wire::word(memory, a[0])?;
                if wire::word(memory, a[1])? > 2 {
                    return Err(Error::InvalidArgument("hid: invalid gyro zero-drift mode"));
                }
                let sampler = Sampler::new();
                if ours(handle) && sampler.motion_enabled() && sampler.motion_available() {
                    return Err(Error::Unsupported(
                        "hid: zero-drift calibration for a live motion sensor is not implemented",
                    ));
                }
            }
            Operation::SensorStates => {
                let count = self.fill(memory, a[1], a[2] as i32, a[3])?;
                wire::write(memory, a[0], &count.to_le_bytes())?;
            }
            Operation::SensorState => {
                self.fill(memory, a[0], 1, a[1])?;
            }
            Operation::SensorStatesPublic => {
                return self
                    .fill(memory, a[0], a[1] as i32, a[2])
                    .map(|count| count as u64);
            }
            _ => return Err(Error::Unsupported("hid: unknown sensor operation")),
        }
        Ok(0)
    }

    fn fill(
        &self,
        memory: &mut AddressSpace,
        output: u64,
        max: i32,
        handle: u64,
    ) -> Result<i32, Error> {
        if max <= 0 {
            return Ok(0);
        }
        let valid = ours(wire::word(memory, handle)?);
        let bytes = max as u64 * 96;
        if !memory.writable(GuestAddr::new(output), bytes) {
            return Err(Error::InvalidArgument(
                "hid: six-axis output is not writable",
            ));
        }
        let mut samples = [rest(); RING_LEN];
        let count = if valid && self.running && Sampler::new().motion_enabled() {
            let capacity = (max as usize).min(RING_LEN);
            MotionFusion::gamepad().read(clock::monotonic_ns(), &mut samples[..capacity])
        } else {
            0
        };
        for index in 0..max as usize {
            let sample = if count == 0 {
                &samples[0]
            } else {
                &samples[index.min(count - 1)]
            };
            wire::write(
                memory,
                wire::address(output, index as u64 * 96)?,
                &encode(sample),
            )?;
        }
        Ok(max)
    }
}

fn ours(handle: u32) -> bool {
    handle & 0xff == wire::style_index()
        && (handle >> 8) & 0xff == wire::pad_id()
        && (handle >> 16) & 0xff == 2
}

fn rest() -> MotionState {
    MotionState {
        delta_ns: 0,
        sampling: 0,
        acc: [0.0, 0.0, -1.0],
        gyro: [0.0; 3],
        angle: [0.0; 3],
        direction: [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
        attributes: 0,
        reserved: 0,
    }
}

fn encode(sample: &MotionState) -> [u8; 96] {
    let mut bytes = [0; 96];
    bytes[..8].copy_from_slice(&sample.delta_ns.to_le_bytes());
    bytes[8..16].copy_from_slice(&sample.sampling.to_le_bytes());
    for (dst, value) in bytes[16..88].chunks_exact_mut(4).zip(
        sample
            .acc
            .into_iter()
            .chain(sample.gyro)
            .chain(sample.angle)
            .chain(sample.direction),
    ) {
        dst.copy_from_slice(&value.to_le_bytes());
    }
    bytes[88..92].copy_from_slice(&sample.attributes.to_le_bytes());
    bytes[92..96].copy_from_slice(&sample.reserved.to_le_bytes());
    bytes
}
