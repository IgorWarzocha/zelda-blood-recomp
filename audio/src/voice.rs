//! Resampled voice walk. Only the ADPCM cursor is written back.
//!
//! `voice_render` in `audio_mixer.c`. The renderer advances the voice afterwards.

use crate::Error;
use crate::adpcm::{self, Cursor};
use crate::audren::{SampleFormat, ServerVoice, VOICE_CHANNELS};
use crate::guest::GuestMemory;
use crate::pcm;

pub const MAX_FRAME: usize = 1024;

#[derive(Clone, Copy)]
struct Walk {
    index: usize,
    offset: u64,
    loops: i32,
    valid: [bool; 4],
    ended: bool,
    cursor: Cursor,
}

pub fn render(
    voice: &mut ServerVoice,
    memory: &GuestMemory,
    output_rate: i32,
    frames: usize,
    out: &mut [[f32; MAX_FRAME]; VOICE_CHANNELS],
) -> Result<(), Error> {
    let pitch = if voice.input.pitch > 0.0 {
        voice.input.pitch
    } else {
        1.0
    };
    let advance = voice.input.sample_rate as f64 * f64::from(pitch) / f64::from(output_rate);
    let mut walk = Walk::from_voice(voice);
    skip_empty(&mut walk, voice);
    let channels = voice.input.channel_count as usize;
    let mut fraction = voice.fraction;
    for frame in 0..frames {
        let mut next = walk;
        step(&mut next, voice);
        for channel in 0..channels.min(VOICE_CHANNELS) {
            let first = sample_at(&mut walk, voice, memory, channel)?;
            let second = sample_at(&mut next, voice, memory, channel)?;
            let mixed = f64::from(first) + (f64::from(second) - f64::from(first)) * fraction;
            out[channel][frame] = mixed as f32;
        }
        fraction += advance;
        while fraction >= 1.0 {
            fraction -= 1.0;
            step(&mut walk, voice);
        }
    }
    voice.adpcm.history = [walk.cursor.h1, walk.cursor.h2];
    voice.adpcm.buffer = walk.cursor.buffer;
    voice.adpcm.at = walk.cursor.at;
    Ok(())
}

impl Walk {
    fn from_voice(voice: &ServerVoice) -> Self {
        Self {
            index: voice.index as usize,
            offset: voice.offset,
            loops: voice.loops_done,
            valid: voice.valid,
            ended: false,
            cursor: Cursor {
                h1: voice.adpcm.history[0],
                h2: voice.adpcm.history[1],
                buffer: voice.adpcm.buffer,
                at: voice.adpcm.at,
            },
        }
    }
}

fn sample_at(
    walk: &mut Walk,
    voice: &ServerVoice,
    memory: &GuestMemory,
    channel: usize,
) -> Result<f32, Error> {
    if walk.ended || walk.index >= 4 || !walk.valid[walk.index] {
        return Ok(0.0);
    }
    let buffer = &voice.buffers[walk.index];
    let index = buffer.start as u64 + walk.offset;
    let format = voice.input.sample_format;
    let channels = voice.input.channel_count as usize;
    if format == SampleFormat::Adpcm as u8 {
        if channels != 1 || voice.input.extra_address == 0 || voice.input.extra_size < 32 {
            return Ok(0.0);
        }
        return adpcm::sample(
            &mut walk.cursor,
            buffer,
            walk.index,
            memory,
            index,
            voice.input.extra_address,
        );
    }
    let bytes = pcm::width(format);
    if bytes == 0 || channel >= channels {
        return Ok(0.0);
    }
    let at = (index * channels as u64 + channel as u64) * bytes as u64;
    if at + bytes as u64 > buffer.size {
        return Ok(0.0);
    }
    let sample = memory.read(buffer.address + at, bytes)?;
    Ok(pcm::normalize(format, sample))
}

fn skip_empty(walk: &mut Walk, voice: &ServerVoice) {
    while !walk.ended
        && walk.index < 4
        && walk.valid[walk.index]
        && voice.buffers[walk.index].is_empty()
    {
        let buffer = &voice.buffers[walk.index];
        if buffer.looped != 0 && buffer.loop_count < 0 {
            break;
        }
        let end = buffer.end_of_stream != 0;
        walk.valid[walk.index] = false;
        walk.offset = 0;
        walk.loops = 0;
        walk.index = (walk.index + 1) & 3;
        if end {
            walk.ended = true;
        }
    }
}

fn step(walk: &mut Walk, voice: &ServerVoice) {
    if walk.ended || walk.index >= 4 || !walk.valid[walk.index] {
        walk.ended = true;
        return;
    }
    let buffer = &voice.buffers[walk.index];
    let length = (buffer.end - buffer.start) as u64;
    walk.offset += 1;
    if walk.offset < length {
        return;
    }
    if buffer.looped != 0 && (buffer.loop_count < 0 || walk.loops < buffer.loop_count) {
        walk.loops += 1;
        walk.offset = if buffer.loop_start > buffer.start && buffer.loop_start < buffer.end {
            (buffer.loop_start - buffer.start) as u64
        } else {
            0
        };
        return;
    }
    let end = buffer.end_of_stream != 0;
    walk.valid[walk.index] = false;
    walk.offset = 0;
    walk.loops = 0;
    walk.index = (walk.index + 1) & 3;
    if end {
        walk.ended = true;
    }
    skip_empty(walk, voice);
}
