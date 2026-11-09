//! Final-mix limiter. `mix_limiter` in `runtime/audio_mixer.c`.

use crate::Error;
use crate::audren::{EffectIn, LimiterParam, MixIn};
use crate::fx_state::EffectSlot;
use crate::wire_copy::read_wire;

pub fn process(
    buf: &mut [f32],
    frame: usize,
    offset: &[i32],
    mix_id: i32,
    mixes: &[MixIn],
    effect: &EffectIn,
    slot: &mut EffectSlot,
) -> Result<(), Error> {
    let param: LimiterParam = read_wire(&effect.specific)?;
    let channels = i32::from(param.channels);
    if !(1..=6).contains(&channels) {
        if effect.enabled != 0 {
            return Err(Error::Rejected("limiter channel count"));
        }
        return Ok(());
    }
    if effect.enabled != 0
        && (slot.delay.is_empty()
            || param.delay_min < 1
            || param.delay_min > param.delay_max
            || !(0.0..=1.0).contains(&param.attack)
            || !(0.0..=1.0).contains(&param.release))
    {
        return Err(Error::Rejected("limiter parameters"));
    }
    let base = offset.get(mix_id as usize).copied().unwrap_or(0);
    let limit = mixes
        .get(mix_id as usize)
        .map(|mix| mix.buffer_count)
        .unwrap_or(0);
    for channel in 0..channels as usize {
        let input = param.input[channel] as i32;
        let output = param.output[channel] as i32;
        if input >= limit || output >= limit {
            return Err(Error::Rejected("limiter mix buffer"));
        }
        let source = channel_copy(buf, frame, base + input);
        if effect.enabled == 0 {
            if input != output {
                let start = (base + output) as usize * frame;
                buf[start..start + frame].copy_from_slice(&source);
            }
            continue;
        }
        let start = (base + output) as usize * frame;
        for (index, sample) in source.iter().enumerate() {
            let x = (*sample * (32768.0 / 32767.0)) * param.input_gain;
            let level = x.abs();
            let follow = if level > slot.detector[channel] {
                param.attack
            } else {
                param.release
            };
            slot.detector[channel] += follow * (level - slot.detector[channel]);
            let attenuation = if slot.detector[channel] > param.threshold {
                param.threshold / slot.detector[channel]
            } else {
                1.0
            };
            let follow = if slot.compression[channel] > attenuation {
                param.attack
            } else {
                param.release
            };
            slot.compression[channel] += follow * (attenuation - slot.compression[channel]);
            let delay_at = channel * param.delay_max as usize + slot.position[channel] as usize;
            let delayed = slot.delay.get(delay_at).copied().unwrap_or(0.0);
            buf[start + index] =
                delayed * slot.compression[channel] * param.output_gain * (32767.0 / 32768.0);
            if let Some(stored) = slot.delay.get_mut(delay_at) {
                *stored = x;
            }
            slot.position[channel] = (slot.position[channel] + 1) % param.delay_min;
            if param.statistics_enabled != 0 {
                slot.peak[channel] = slot.peak[channel].max(level);
                slot.minimum[channel] = slot.minimum[channel].min(slot.compression[channel]);
            }
        }
    }
    Ok(())
}

fn channel_copy(buf: &[f32], frame: usize, index: i32) -> Vec<f32> {
    let start = index.max(0) as usize * frame;
    buf.get(start..start + frame).unwrap_or(&[]).to_vec()
}
