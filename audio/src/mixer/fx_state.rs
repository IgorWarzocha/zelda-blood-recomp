//! Per-effect state owned by the mixer. Delay lines live with the effect that fills them.

use crate::Error;
use crate::audren::{EffectIn, revision_number};
use crate::wire_read::{f32_at, i32_at, u16_at};

#[derive(Clone, Debug)]
pub struct EffectSlot {
    pub dsp: Option<crate::effects::EffectDsp>,
    pub reverb: Option<crate::reverb::Reverb3d>,
    pub reverb_param: Option<crate::reverb::Param>,
    pub reverb_pending: bool,
    pub delay: Vec<f32>,
    pub detector: [f32; 6],
    pub compression: [f32; 6],
    pub peak: [f32; 6],
    pub minimum: [f32; 6],
    pub position: [i32; 6],
    pub delay_max: i32,
    pub channels: i32,
    pub kind: u8,
    pub wire: [u8; 0xa0],
    pub biquad_z: [[f32; 2]; 6],
    pub numerator: [f32; 3],
    pub denominator: [f32; 2],
    pub biquad_channels: u8,
}

impl EffectSlot {
    pub fn new() -> Self {
        Self {
            dsp: None,
            reverb: None,
            reverb_param: None,
            reverb_pending: false,
            delay: Vec::new(),
            detector: [0.0; 6],
            compression: [1.0; 6],
            peak: [0.0; 6],
            minimum: [1.0; 6],
            position: [0; 6],
            delay_max: 0,
            channels: 0,
            kind: 0,
            wire: [0; 0xa0],
            biquad_z: [[0.0; 2]; 6],
            numerator: [0.0; 3],
            denominator: [0.0; 2],
            biquad_channels: 0,
        }
    }
}

impl Default for EffectSlot {
    fn default() -> Self {
        Self::new()
    }
}

// Load effect parameters into the current mixer slots.
pub(super) fn update(
    revision: u32,
    effects: &[EffectIn],
    slots: &mut [EffectSlot],
) -> Result<(), Error> {
    let revision = revision_number(revision);
    for (effect, slot) in effects.iter().zip(slots.iter_mut()) {
        let reset = effect.is_new != 0 || slot.kind != effect.kind;
        if reset {
            *slot = EffectSlot::new();
        }
        crate::effects::lifecycle::update(effect, slot, revision)?;
        if effect.kind == 6 {
            load_biquad(revision, effect, slot)?;
        }
        if effect.kind == 7 {
            load_limiter(effect, slot)?;
        } else if !slot.delay.is_empty() {
            slot.delay.clear();
        }
        let copy = effect.specific.len().min(slot.wire.len());
        slot.wire[..copy].copy_from_slice(&effect.specific[..copy]);
        slot.kind = effect.kind;
    }
    Ok(())
}

fn load_biquad(revision: u32, effect: &EffectIn, slot: &mut EffectSlot) -> Result<(), Error> {
    let bytes = &effect.specific;
    if revision >= 15 {
        slot.biquad_channels = *bytes.get(36).unwrap_or(&0);
        if *bytes.get(37).unwrap_or(&0) == 0 || (*bytes.get(37).unwrap_or(&0) == 1 && revision < 6)
        {
            slot.biquad_z = [[0.0; 2]; 6];
        }
        for index in 0..3 {
            slot.numerator[index] = f32_at(bytes, 16 + index * 4)?;
        }
        for index in 0..2 {
            slot.denominator[index] = f32_at(bytes, 28 + index * 4)?;
        }
    } else {
        slot.biquad_channels = *bytes.get(22).unwrap_or(&0);
        if *bytes.get(23).unwrap_or(&0) == 0 || (*bytes.get(23).unwrap_or(&0) == 1 && revision < 6)
        {
            slot.biquad_z = [[0.0; 2]; 6];
        }
        for index in 0..3 {
            slot.numerator[index] = f32::from(i16_at(bytes, 12 + index * 2)?) / 16384.0;
        }
        for index in 0..2 {
            slot.denominator[index] = f32::from(i16_at(bytes, 18 + index * 2)?) / 16384.0;
        }
    }
    if effect.enabled != 0 && !(1..=6).contains(&slot.biquad_channels) {
        return Err(Error::Rejected("biquad effect channel count"));
    }
    Ok(())
}

fn i16_at(bytes: &[u8], at: usize) -> Result<i16, Error> {
    crate::wire_read::i16_at(bytes, at)
}

fn load_limiter(effect: &EffectIn, slot: &mut EffectSlot) -> Result<(), Error> {
    let channels = i32::from(u16_at(&effect.specific, 14).unwrap_or(0));
    let delay_max = i32_at(&effect.specific, 60).unwrap_or(0);
    let status = effect.specific.get(64).copied().unwrap_or(0);
    if effect.is_new != 0
        || slot.delay.is_empty()
        || status == 0
        || channels != slot.channels
        || delay_max != slot.delay_max
    {
        slot.delay.clear();
        slot.delay_max = delay_max;
        slot.channels = channels;
        slot.detector = [0.0; 6];
        slot.position = [0; 6];
        slot.compression = [1.0; 6];
        slot.minimum = [1.0; 6];
        slot.peak = [0.0; 6];
        if effect.enabled != 0 {
            if !(1..=6).contains(&channels) || !(1..=192_000).contains(&delay_max) {
                return Err(Error::Rejected("limiter delay dimensions"));
            }
            slot.delay = vec![0.0; channels as usize * delay_max as usize];
        }
    }
    if effect.specific.get(66).copied().unwrap_or(0) != 0 {
        slot.peak = [0.0; 6];
        slot.minimum = [1.0; 6];
    }
    Ok(())
}
