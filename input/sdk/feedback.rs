//! Logical Switch vibration devices driving the real SDL gamepad motors.

use super::{Error, Operation, wire};
use crate::{Rumble, Sampler, clock, envset, rumble_motor};
use memory::AddressSpace;

const NEUTRAL: [f32; 4] = [0.0, 160.0, 0.0, 320.0];

pub(super) struct Vibration {
    last: [[f32; 4]; 2],
    at: [Option<u64>; 2],
    allowed: bool,
    sent: [u16; 2],
    sent_hd: [[f32; 4]; 2],
    sent_at: Option<u64>,
    absence_logged: bool,
}

impl Default for Vibration {
    fn default() -> Self {
        Self {
            last: [NEUTRAL; 2],
            at: [None; 2],
            allowed: true,
            sent: [0; 2],
            sent_hd: [NEUTRAL; 2],
            sent_at: None,
            absence_logged: false,
        }
    }
}

impl Vibration {
    pub(super) fn call(
        &mut self,
        op: Operation,
        a: [u64; 4],
        memory: &mut AddressSpace,
    ) -> Result<u64, Error> {
        match op {
            Operation::VibrationHandles => {
                let (base, count) = handle_shape(a[3] as u32)
                    .ok_or(Error::InvalidArgument("hid: invalid vibration style set"))?;
                return wire::handles(memory, a[0], a[1] as i32, a[2], base, count);
            }
            Operation::VibrationInitialize => {
                side(wire::word(memory, a[0])?);
            }
            Operation::VibrationSend => self.send(memory, a[0], a[1])?,
            Operation::VibrationSendMany => {
                let count = a[2] as i32;
                if count < 0 || (count != 0 && (a[0] == 0 || a[1] == 0)) {
                    return Err(Error::InvalidArgument("hid: invalid vibration batch"));
                }
                for index in 0..count as u64 {
                    self.send(
                        memory,
                        wire::address(a[0], index * 4)?,
                        wire::address(a[1], index * 16)?,
                    )?;
                }
            }
            Operation::VibrationActual => {
                let value = side(wire::word(memory, a[1])?)
                    .map(|side| self.last[side])
                    .unwrap_or(NEUTRAL);
                let mut bytes = [0; 16];
                for (dst, value) in bytes.chunks_exact_mut(4).zip(value) {
                    dst.copy_from_slice(&value.to_le_bytes());
                }
                wire::write(memory, a[0], &bytes)?;
            }
            Operation::VibrationInfo => {
                let position = side(wire::word(memory, a[1])?);
                let mut bytes = [0; 8];
                if let Some(side) = position {
                    bytes[..4].copy_from_slice(&1u32.to_le_bytes());
                    bytes[4..].copy_from_slice(&(side as u32 + 1).to_le_bytes());
                }
                wire::write(memory, a[0], &bytes)?;
            }
            Operation::VibrationMounted => {
                let mounted = side(wire::word(memory, a[1])?).is_some();
                wire::write(memory, a[0], &[u8::from(mounted)])?;
            }
            Operation::VibrationPermitted => wire::write(memory, a[0], &[u8::from(self.allowed)])?,
            Operation::VibrationPermit => {
                self.allowed = a[0] as u8 != 0;
                self.update()?;
            }
            _ => return Err(Error::Unsupported("hid: unknown vibration operation")),
        }
        Ok(0)
    }

    fn send(&mut self, memory: &AddressSpace, handle: u64, value: u64) -> Result<(), Error> {
        let handle = wire::word(memory, handle)?;
        let bytes = wire::read::<16>(memory, value)?;
        let Some(side) = side(handle) else {
            return Ok(());
        };
        let mut sample = [0.0; 4];
        for (out, bytes) in sample.iter_mut().zip(bytes.chunks_exact(4)) {
            *out = f32::from_le_bytes(bytes.try_into().unwrap());
        }
        self.last[side] = if sample.iter().all(|value| value.is_finite()) {
            sample
        } else {
            NEUTRAL
        };
        self.at[side] = Some(clock::monotonic_ns());
        self.update()
    }

    fn update(&mut self) -> Result<(), Error> {
        let now = clock::monotonic_ns();
        let mut bands = [0.0f32; 2];
        let mut hd = [NEUTRAL; 2];
        let strength = setting("RUMBLE_STRENGTH", 130.0).clamp(0.0, 300.0) / 100.0;
        let curve = setting("RUMBLE_CURVE", 0.6).clamp(0.2, 1.5);
        for side in 0..2 {
            if !self.allowed || self.at[side].is_none_or(|at| now.saturating_sub(at) > 250_000_000)
            {
                continue;
            }
            let [al, fl, ah, fh] = self.last[side];
            let (al, ah, sl, sh) = (clamp(al), clamp(ah), light(fl), light(fh));
            bands[0] = bands[0].max(((al * (1.0 - sl)).powi(2) + (ah * (1.0 - sh)).powi(2)).sqrt());
            bands[1] = bands[1].max(((al * sl).powi(2) + (ah * sh).powi(2)).sqrt());
            hd[side] = [
                shaped(al, curve, strength),
                fl,
                shaped(ah, curve, strength),
                fh,
            ];
        }
        let motors = bands.map(|amplitude| rumble_motor(clamp(amplitude), curve, strength));
        let on = motors != [0; 2];
        let changed = motors != self.sent || hd != self.sent_hd;
        let gap = self.sent_at.map_or(u64::MAX, |at| now.saturating_sub(at));
        if if changed {
            on && gap < 10_000_000
        } else {
            !on || gap < 50_000_000
        } {
            return Ok(());
        }
        let duration_ms = if on { 250 } else { 0 };
        let mut sampler = Sampler::new();
        let accepted = sampler.rumble_hd(hd, duration_ms)
            || sampler.rumble(Rumble {
                low: motors[0],
                high: motors[1],
                duration_ms,
            });
        if !accepted && !self.absence_logged {
            // Logical vibration handles also exist for keyboard-only play, as in the reference.
            eprintln!(
                "hid: vibration accepted by the logical controller; no SDL motor output available"
            );
            self.absence_logged = true;
        }
        self.sent = motors;
        self.sent_hd = hd;
        self.sent_at = Some(now);
        Ok(())
    }
}

fn side(handle: u32) -> Option<usize> {
    let side = (handle >> 16) & 0xff;
    (handle & 0xff == wire::style_index() && (handle >> 8) & 0xff == wire::pad_id() && side < 2)
        .then_some(side as usize)
}
fn setting(key: &str, fallback: f32) -> f32 {
    envset::get(key)
        .and_then(|value| value.parse::<f32>().ok())
        .filter(|value| value.is_finite())
        .unwrap_or(fallback)
}
fn shaped(amplitude: f32, curve: f32, strength: f32) -> f32 {
    rumble_motor(amplitude, curve, strength) as f32 / 65535.0
}
fn clamp(value: f32) -> f32 {
    if value > 0.0 { value.min(1.0) } else { 0.0 }
}
fn light(frequency: f32) -> f32 {
    if frequency > 160.0 {
        if frequency < 320.0 {
            (frequency / 160.0).log2()
        } else {
            1.0
        }
    } else {
        0.0
    }
}

// One shape owner for execution and before-owner guest-memory admission.
pub(super) fn handle_shape(style: u32) -> Option<(u32, u32)> {
    if style.count_ones() != 1 {
        return None;
    }
    let rows = [
        (0, 2, 3),
        (1, 2, 4),
        (2, 2, 5),
        (3, 1, 6),
        (4, 1, 0x10007),
        (5, 1, 8),
        (10, 1, 0xd),
        (8, 2, 4),
        (30, 2, 0x21),
        (29, 2, 0x20),
    ];
    let (_, count, base) = rows
        .into_iter()
        .find(|(bit, _, _)| style >> bit & 1 != 0)
        .unwrap_or((0, 0, 0));
    Some((
        base,
        if envset::get("RUMBLE").as_deref() == Some("0") {
            0
        } else {
            count
        },
    ))
}
