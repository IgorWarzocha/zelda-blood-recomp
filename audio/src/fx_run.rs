//! One mix's effects, in `order`. Inline kinds follow `mix_effects` in `audio_mixer.c`.

use crate::Error;
use crate::audren::{EffectIn, MIX_BUSES, MixIn};
use crate::fx_limit;
use crate::fx_state::EffectSlot;
use crate::guest::GuestMemory;
use crate::wire_read::f32_at;

pub fn apply(
    buf: &mut [f32],
    frame: usize,
    offset: &[i32],
    mix_id: i32,
    mixes: &[MixIn],
    effects: &[EffectIn],
    slots: &mut [EffectSlot],
    memory: &mut GuestMemory,
    revision: u32,
    reported: &mut u32,
) -> Result<(), Error> {
    let mut order: Vec<usize> = Vec::new();
    for (index, effect) in effects.iter().enumerate() {
        if effect.kind == 0 || effect.mix_id != mix_id || index >= slots.len() {
            continue;
        }
        let mut at = order.len();
        while at > 0 && effects[order[at - 1]].order > effect.order {
            at -= 1;
        }
        order.insert(at, index);
    }
    for index in order {
        dispatch(
            buf,
            frame,
            offset,
            mix_id,
            mixes,
            &effects[index],
            &mut slots[index],
            memory,
            revision,
            reported,
        )?;
    }
    Ok(())
}

fn dispatch(
    buf: &mut [f32],
    frame: usize,
    offset: &[i32],
    mix_id: i32,
    mixes: &[MixIn],
    effect: &EffectIn,
    slot: &mut EffectSlot,
    memory: &mut GuestMemory,
    revision: u32,
    reported: &mut u32,
) -> Result<(), Error> {
    match effect.kind {
        1 => buffer_mix(buf, frame, offset, mix_id, mixes, effect),
        6 => biquad(buf, frame, offset, mix_id, mixes, effect, slot),
        3 | 4 | 5 | 9 => dsp_or_copy(buf, frame, offset, mix_id, mixes, effect, revision),
        7 => fx_limit::process(buf, frame, offset, mix_id, mixes, effect, slot),
        2 | 8 => {
            let _memory = memory;
            if effect.enabled == 0 {
                copy_mapped(buf, frame, offset, mix_id, mixes, effect)
            } else {
                Err(Error::Rejected(
                    "audio effect is enabled before its state is built",
                ))
            }
        }
        kind => {
            if effect.enabled != 0 && kind < 32 {
                *reported |= 1 << kind;
            }
            Ok(())
        }
    }
}

fn dsp_or_copy(
    buf: &mut [f32],
    frame: usize,
    offset: &[i32],
    mix_id: i32,
    mixes: &[MixIn],
    effect: &EffectIn,
    _revision: u32,
) -> Result<(), Error> {
    if effect.enabled == 0 {
        return copy_mapped(buf, frame, offset, mix_id, mixes, effect);
    }
    Err(Error::Rejected("audio DSP effect state missing"))
}

fn buffer_mix(
    buf: &mut [f32],
    frame: usize,
    offset: &[i32],
    mix_id: i32,
    mixes: &[MixIn],
    effect: &EffectIn,
) -> Result<(), Error> {
    if effect.enabled == 0 {
        return Ok(());
    }
    let count = u32_at_count(&effect.specific)?;
    if count > MIX_BUSES as u32 {
        return Err(Error::Rejected("buffer-mix effect count"));
    }
    let base = offset[mix_id as usize];
    let limit = mixes[mix_id as usize].buffer_count;
    for channel in 0..count as usize {
        let input = effect.specific[channel] as i32;
        let output = effect.specific[MIX_BUSES + channel] as i32;
        if input >= limit || output >= limit {
            return Err(Error::Rejected("buffer-mix effect index"));
        }
        let volume = f32_at(&effect.specific, 2 * MIX_BUSES + channel * 4)?;
        let source = channel_owned(buf, frame, base + input);
        let start = (base + output) as usize * frame;
        for (dst, sample) in buf[start..start + frame].iter_mut().zip(source) {
            *dst += (sample * 32768.0 * volume).ceil() / 32768.0;
        }
    }
    Ok(())
}

fn u32_at_count(specific: &[u8]) -> Result<u32, Error> {
    crate::wire_read::u32_at(specific, 2 * MIX_BUSES + MIX_BUSES * 4)
}

fn biquad(
    buf: &mut [f32],
    frame: usize,
    offset: &[i32],
    mix_id: i32,
    mixes: &[MixIn],
    effect: &EffectIn,
    slot: &mut EffectSlot,
) -> Result<(), Error> {
    let channels = slot.biquad_channels as usize;
    if !(1..=6).contains(&channels) {
        if effect.enabled != 0 {
            return Err(Error::Rejected("biquad effect channel count"));
        }
        return Ok(());
    }
    let base = offset[mix_id as usize];
    let limit = mixes[mix_id as usize].buffer_count;
    for channel in 0..channels {
        let input = effect.specific[channel] as i32;
        let output = effect.specific[6 + channel] as i32;
        if input >= limit || output >= limit {
            return Err(Error::Rejected("audio DSP effect buffer index"));
        }
        if effect.enabled == 0 {
            if input != output {
                let source = channel_owned(buf, frame, base + input);
                buf[(base + output) as usize * frame..][..frame].copy_from_slice(&source);
            }
            continue;
        }
        let source = channel_owned(buf, frame, base + input);
        let start = (base + output) as usize * frame;
        for (sample_index, sample) in source.iter().enumerate() {
            let y = slot.numerator[0] * *sample + slot.biquad_z[channel][0];
            slot.biquad_z[channel][0] =
                slot.numerator[1] * *sample + slot.denominator[0] * y + slot.biquad_z[channel][1];
            slot.biquad_z[channel][1] = slot.numerator[2] * *sample + slot.denominator[1] * y;
            buf[start + sample_index] = y;
        }
    }
    Ok(())
}

fn copy_mapped(
    buf: &mut [f32],
    frame: usize,
    offset: &[i32],
    mix_id: i32,
    mixes: &[MixIn],
    effect: &EffectIn,
) -> Result<(), Error> {
    let channels = effect.specific.get(14).copied().unwrap_or(0) as usize;
    let channels = channels.min(6);
    let base = offset.get(mix_id as usize).copied().unwrap_or(0);
    let limit = mixes
        .get(mix_id as usize)
        .map(|mix| mix.buffer_count)
        .unwrap_or(0);
    for channel in 0..channels {
        let input = effect.specific[channel] as i32;
        let output = effect.specific[6 + channel] as i32;
        if input >= limit || output >= limit || input == output {
            continue;
        }
        let source = channel_owned(buf, frame, base + input);
        buf[(base + output) as usize * frame..][..frame].copy_from_slice(&source);
    }
    Ok(())
}

fn channel_owned(buf: &[f32], frame: usize, index: i32) -> Vec<f32> {
    let start = index.max(0) as usize * frame;
    buf.get(start..start + frame).unwrap_or(&[]).to_vec()
}
