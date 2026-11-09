//! Vibration device handles and the last value the game sent.

use crate::Error;

const STYLE_INDEX_FULL_KEY: u32 = 3;
const STYLE_INDEX_HANDHELD: u32 = 4;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VibrationValue {
    pub amp_low: f32,
    pub freq_low: f32,
    pub amp_high: f32,
    pub freq_high: f32,
}

impl Default for VibrationValue {
    fn default() -> Self {
        Self {
            amp_low: 0.0,
            freq_low: 160.0,
            amp_high: 0.0,
            freq_high: 320.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VibrationInfo {
    pub kind: u32,
    pub position: u32,
}

struct StyleRow {
    bit: u32,
    count: u32,
    base: u32,
}

const TABLE: &[StyleRow] = &[
    StyleRow {
        bit: 0,
        count: 2,
        base: 0x3,
    },
    StyleRow {
        bit: 1,
        count: 2,
        base: 0x4,
    },
    StyleRow {
        bit: 2,
        count: 2,
        base: 0x5,
    },
    StyleRow {
        bit: 3,
        count: 1,
        base: 0x6,
    },
    StyleRow {
        bit: 4,
        count: 1,
        base: 0x10007,
    },
    StyleRow {
        bit: 5,
        count: 1,
        base: 0x8,
    },
    StyleRow {
        bit: 10,
        count: 1,
        base: 0xd,
    },
    StyleRow {
        bit: 8,
        count: 2,
        base: 0x4,
    },
    StyleRow {
        bit: 30,
        count: 2,
        base: 0x21,
    },
    StyleRow {
        bit: 29,
        count: 2,
        base: 0x20,
    },
];

pub struct Vibration {
    handheld: bool,
    disabled: bool,
    allowed: bool,
    last: [VibrationValue; 2],
}

impl Vibration {
    pub fn install(handheld: bool) -> Self {
        Self {
            handheld,
            disabled: false,
            allowed: true,
            last: [VibrationValue::default(); 2],
        }
    }

    pub fn set_disabled(&mut self, disabled: bool) {
        self.disabled = disabled;
    }

    fn pad_id(&self) -> u32 {
        if self.handheld { 0x20 } else { 0 }
    }

    fn style_index(&self) -> u32 {
        if self.handheld {
            STYLE_INDEX_HANDHELD
        } else {
            STYLE_INDEX_FULL_KEY
        }
    }

    pub fn handles(&self, max: i32, id: u32, style: u32) -> Result<Vec<u32>, Error> {
        if max <= 0 || style.count_ones() != 1 || id >= 8 && id != 0x10 && id != 0x20 {
            return Err(Error::Fatal(
                "nn::hid::GetVibrationDeviceHandles: invalid arguments",
            ));
        }
        if self.disabled {
            return Ok(Vec::new());
        }
        for row in TABLE {
            if style >> row.bit & 1 == 0 {
                continue;
            }
            let count = row.count.min(max as u32);
            return Ok((0..count)
                .map(|k| (row.base | id << 8) + (k << 16))
                .collect());
        }
        Ok(Vec::new())
    }

    fn side(&self, handle: u32) -> Option<usize> {
        let dev = handle >> 16 & 0xff;
        if (handle & 0xff) == self.style_index() && (handle >> 8 & 0xff) == self.pad_id() && dev < 2
        {
            Some(dev as usize)
        } else {
            None
        }
    }

    pub fn send(&mut self, handle: u32, value: Option<VibrationValue>) -> Result<(), Error> {
        let Some(value) = value else {
            return Err(Error::Fatal(
                "nn::hid::detail::SendVibrationValue: null value",
            ));
        };
        let Some(side) = self.side(handle) else {
            return Ok(());
        };
        self.last[side] = if finite(value) {
            value
        } else {
            VibrationValue::default()
        };
        Ok(())
    }

    pub fn actual(&self, handle: u32) -> Result<VibrationValue, Error> {
        Ok(self
            .side(handle)
            .map(|side| self.last[side])
            .unwrap_or_default())
    }

    pub fn info(&self, handle: u32) -> VibrationInfo {
        match self.side(handle) {
            Some(side) => VibrationInfo {
                kind: 1,
                position: side as u32 + 1,
            },
            None => VibrationInfo {
                kind: 0,
                position: 0,
            },
        }
    }

    pub fn mounted(&self, handle: u32) -> bool {
        self.side(handle).is_some()
    }

    pub fn permitted(&self) -> bool {
        self.allowed
    }

    pub fn permit(&mut self, on: bool) {
        self.allowed = on;
    }
}

fn finite(value: VibrationValue) -> bool {
    value.amp_low.is_finite()
        && value.amp_high.is_finite()
        && value.freq_low.is_finite()
        && value.freq_high.is_finite()
}

/// `rumble_motor` from `runtime/input.c`.
pub fn rumble_motor(amplitude: f32, curve: f32, strength: f32) -> u16 {
    if !(amplitude > 0.0) || !(strength > 0.0) {
        return 0;
    }
    let clamped = if amplitude > 1.0 { 1.0 } else { amplitude };
    let mixed = clamped.powf(curve) * strength * 65535.0 + 0.5;
    if mixed >= 65535.0 {
        65535
    } else {
        mixed as u16
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_key_handles_and_neutral_replacement() {
        let mut vib = Vibration::install(false);
        assert!(vib.handles(2, 99, 1).is_err());
        let handles = vib.handles(2, 0, 1).unwrap();
        assert_eq!(handles, vec![0x3, 0x10003]);
        vib.set_disabled(true);
        assert!(vib.handles(2, 0, 1).unwrap().is_empty());
        vib.set_disabled(false);
        vib.send(
            handles[0],
            Some(VibrationValue {
                amp_low: f32::NAN,
                ..VibrationValue::default()
            }),
        )
        .unwrap();
        assert_eq!(vib.actual(handles[0]).unwrap(), VibrationValue::default());
        assert_eq!(vib.info(handles[1]).position, 2);
        assert!(vib.mounted(handles[0]));
        assert_eq!(rumble_motor(0.0, 1.0, 1.0), 0);
        assert_eq!(rumble_motor(1.0, 1.0, 1.0), 65535);
        assert_eq!(rumble_motor(0.5, 1.0, 1.0), 32768);
    }
}
