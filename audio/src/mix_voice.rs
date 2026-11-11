//! Decode started voices into their destination mix. The voice half of `audio_mixer_render`.

use crate::Error;
use crate::audren::{
    Biquad, BiquadFloat, ChannelIn, MIX_BUSES, MixIn, ServerVoice, VOICE_CHANNELS, VoiceRun,
};
use crate::guest::GuestMemory;
use crate::route::{self, SplitDest, SplitInfo, UNUSED};
use crate::voice::{self, MAX_FRAME};

pub fn mix(
    buf: &mut [f32],
    frame: usize,
    nbuf: i32,
    offset: &[i32],
    voices: &mut [ServerVoice],
    channels: &[ChannelIn],
    mixes: &[MixIn],
    memory: &GuestMemory,
    sample_rate: i32,
    voice_count: i32,
    submix_count: i32,
    splits: &[SplitInfo],
    dests: &mut [SplitDest],
    reported: &mut u32,
) -> Result<(), Error> {
    let mut scratch = [[0.0; MAX_FRAME]; VOICE_CHANNELS];
    let mut filtered = vec![0.0; frame];
    for voice in voices.iter_mut().take(voice_count.max(0) as usize) {
        if voice.input.in_use == 0
            || voice.state != VoiceRun::Started
            || voice.input.sample_rate == 0
        {
            continue;
        }
        let index = voice.index as usize;
        if index >= 4 || !voice.valid[index] {
            continue;
        }
        let count = voice.input.channel_count as usize;
        if !(1..=VOICE_CHANNELS).contains(&count) {
            note(reported, 2);
            continue;
        }
        for row in &mut scratch {
            row.fill(0.0);
        }
        if let Err(error) = voice::render(voice, memory, sample_rate, frame, &mut scratch) {
            eprintln!(
                "audio: voice decode failed id={} slot={} offset={} loops={} played={} consumed={} fraction={} cursor={:?} input={:?}",
                voice.input.id,
                voice.index,
                voice.offset,
                voice.loops_done,
                voice.played,
                voice.consumed,
                voice.fraction,
                voice.adpcm,
                voice.input
            );
            return Err(error);
        }
        apply_biquads(voice, count, frame, &mut scratch);
        if voice.input.splitter_id != UNUSED && (voice.input.splitter_id as usize) < splits.len() {
            mix_split(
                buf,
                frame,
                nbuf,
                offset,
                &scratch,
                count,
                voice.input.volume,
                mixes,
                submix_count,
                &splits[voice.input.splitter_id as usize],
                dests,
                &mut filtered,
            )?;
        } else if route_ok(mixes, submix_count, voice.input.mix_id) {
            mix_channels(
                buf,
                frame,
                nbuf,
                offset,
                &scratch,
                voice,
                channels,
                mixes,
                voice_count,
            )?;
        }
    }
    Ok(())
}

fn note(reported: &mut u32, bit: u32) {
    *reported |= 1 << bit;
}

fn apply_biquads(
    voice: &mut ServerVoice,
    channels: usize,
    frames: usize,
    scratch: &mut [[f32; MAX_FRAME]; VOICE_CHANNELS],
) {
    for filter in 0..2 {
        // REV15 reconstructs VoiceIn with empty Q14 slots; use the float
        // record for both the enable flag and the coefficients.
        let enabled = if voice.use_float_biquads {
            voice.float_biquads[filter].enable != 0
        } else {
            voice.input.biquads[filter].enable != 0
        };
        if !enabled {
            continue;
        }
        let q14 = voice.input.biquads[filter];
        let float = voice.float_biquads[filter];
        let (a0, a1, a2, b1, b2) = coefficients(voice.use_float_biquads, q14, float);
        for channel in 0..channels {
            let state = &mut voice.biquad_state[filter][channel];
            for sample in 0..frames {
                let x = scratch[channel][sample];
                let y = a0 * x + state[0];
                state[0] = a1 * x + b1 * y + state[1];
                state[1] = a2 * x + b2 * y;
                scratch[channel][sample] = y;
            }
        }
    }
}

fn coefficients(float_biquads: bool, q14: Biquad, float: BiquadFloat) -> (f32, f32, f32, f32, f32) {
    if float_biquads {
        (
            float.numerator[0],
            float.numerator[1],
            float.numerator[2],
            float.denominator[0],
            float.denominator[1],
        )
    } else {
        (
            f32::from(q14.numerator[0]) / 16384.0,
            f32::from(q14.numerator[1]) / 16384.0,
            f32::from(q14.numerator[2]) / 16384.0,
            f32::from(q14.denominator[0]) / 16384.0,
            f32::from(q14.denominator[1]) / 16384.0,
        )
    }
}

fn mix_split(
    buf: &mut [f32],
    frame: usize,
    nbuf: i32,
    offset: &[i32],
    scratch: &[[f32; MAX_FRAME]; VOICE_CHANNELS],
    channels: usize,
    volume: f32,
    mixes: &[MixIn],
    submix_count: i32,
    split: &SplitInfo,
    dests: &mut [SplitDest],
    filtered: &mut [f32],
) -> Result<(), Error> {
    for channel in 0..channels {
        let mut index = channel;
        while index < split.ids.len() {
            let id = split.ids[index] as usize;
            index += channels;
            if id >= dests.len()
                || !dests[id].used
                || !route_ok(mixes, submix_count, dests[id].destination)
            {
                continue;
            }
            let gain = dests[id].volume;
            let dest_id = dests[id].destination;
            let mut local = vec![0.0; frame];
            {
                let source = route::filter(&mut dests[id], &scratch[channel][..frame], filtered);
                local[..source.len()].copy_from_slice(source);
            }
            let buffers = mixes[dest_id as usize].buffer_count.min(MIX_BUSES as i32);
            for bus in 0..buffers {
                accumulate(
                    buf,
                    frame,
                    nbuf,
                    offset[dest_id as usize] + bus,
                    &local,
                    gain[bus as usize] * volume,
                );
            }
        }
    }
    Ok(())
}

fn mix_channels(
    buf: &mut [f32],
    frame: usize,
    nbuf: i32,
    offset: &[i32],
    scratch: &[[f32; MAX_FRAME]; VOICE_CHANNELS],
    voice: &ServerVoice,
    channels: &[ChannelIn],
    mixes: &[MixIn],
    voice_count: i32,
) -> Result<(), Error> {
    let mix = voice.input.mix_id as usize;
    let buffers = mixes[mix].buffer_count.min(MIX_BUSES as i32);
    for channel in 0..voice.input.channel_count as usize {
        let id = voice.input.channel_ids[channel];
        if id < 0 || id >= voice_count * 6 || id as usize >= channels.len() {
            continue;
        }
        for bus in 0..buffers {
            accumulate(
                buf,
                frame,
                nbuf,
                offset[mix] + bus,
                &scratch[channel][..frame],
                channels[id as usize].mix[bus as usize] * voice.input.volume,
            );
        }
    }
    Ok(())
}

pub fn route_ok(mixes: &[MixIn], submix_count: i32, id: i32) -> bool {
    id >= 0 && id <= submix_count && (id as usize) < mixes.len() && mixes[id as usize].in_use != 0
}

pub fn accumulate(buf: &mut [f32], frame: usize, nbuf: i32, buffer: i32, src: &[f32], volume: f32) {
    if volume == 0.0 || buffer < 0 || buffer >= nbuf {
        return;
    }
    let start = buffer as usize * frame;
    for (dst, sample) in buf[start..start + frame].iter_mut().zip(src) {
        *dst += *sample * volume;
    }
}
