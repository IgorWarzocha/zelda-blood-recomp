//! One mix's effects, in processing order. [`EffectOrder`] is built once per
//! frame; each mix walks its slice. Inline kinds follow `mix_effects` in
//! `audio_mixer.c`.

use crate::Error;
use crate::audren::{EffectIn, MIX_BUSES, MixIn};
use crate::fx_limit;
use crate::fx_state::EffectSlot;
use crate::guest::GuestMemory;
use crate::wire_read::f32_at;

/// Live effects for one frame, in mix, processing order, then slot.
///
/// `kind == 0` and indexes past the slot table are left out. The frame that
/// builds this owns the effect list until every mix has run.
pub struct EffectOrder {
    entries: Vec<(i32, i32, usize)>,
}

impl EffectOrder {
    pub fn build(effects: &[EffectIn], slot_count: usize) -> Self {
        let mut entries = Vec::new();
        for (index, effect) in effects.iter().enumerate() {
            if effect.kind == 0 || index >= slot_count {
                continue;
            }
            entries.push((effect.mix_id, effect.order, index));
        }
        entries.sort_unstable();
        Self { entries }
    }

    fn for_mix(&self, mix_id: i32) -> impl Iterator<Item = usize> + '_ {
        let first = self.entries.partition_point(|&(mix, _, _)| mix < mix_id);
        self.entries[first..]
            .iter()
            .take_while(move |&&(mix, _, _)| mix == mix_id)
            .map(|&(_, _, index)| index)
    }
}

pub fn apply(
    buf: &mut [f32],
    frame: usize,
    offset: &[i32],
    mix_id: i32,
    mixes: &[MixIn],
    effects: &[EffectIn],
    order: &EffectOrder,
    slots: &mut [EffectSlot],
    memory: &mut GuestMemory,
    revision: u32,
    reported: &mut u32,
) -> Result<(), Error> {
    for index in order.for_mix(mix_id) {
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
        3 | 4 | 5 | 9 => crate::effects::mix::apply(
            buf,
            frame,
            offset,
            mix_id,
            mixes,
            effect,
            slot,
            crate::audren::revision_number(revision),
        ),
        7 => fx_limit::process(buf, frame, offset, mix_id, mixes, effect, slot),
        2 | 8 => crate::fx_guest::apply(buf, frame, offset, mix_id, mixes, effect, memory),
        kind => {
            if effect.enabled != 0 && kind < 32 {
                *reported |= 1 << kind;
            }
            Ok(())
        }
    }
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

fn channel_owned(buf: &[f32], frame: usize, index: i32) -> Vec<f32> {
    let start = index.max(0) as usize * frame;
    buf.get(start..start + frame).unwrap_or(&[]).to_vec()
}
