//! Resampled voice walk. Only the ADPCM cursor is written back.
//!
//! `voice_render` in `audio_mixer.c`. The renderer advances the voice afterwards.
//! Each output sample blends the current and next guest sample with rubato's
//! linear kernel. The fractional phase, wave-buffer loops and ADPCM lookahead
//! stay on this walk.

use crate::Error;
use crate::adpcm::{self, Cursor};
use crate::audren::{SampleFormat, ServerVoice, VOICE_CHANNELS};
use crate::guest::GuestMemory;

mod pcm_reads;

pub(super) mod pcm {
    use crate::audren::SampleFormat;

    pub fn width(format: u8) -> usize {
        match format {
            value if value == SampleFormat::Pcm8 as u8 => 1,
            value if value == SampleFormat::Pcm16 as u8 => 2,
            value if value == SampleFormat::Pcm24 as u8 => 3,
            value if value == SampleFormat::Pcm32 as u8 || value == SampleFormat::PcmF32 as u8 => 4,
            _ => 0,
        }
    }

    pub fn normalize(format: u8, sample: &[u8]) -> f32 {
        match format {
            value if value == SampleFormat::Pcm8 as u8 => sample[0] as i8 as f32 / 128.0,
            value if value == SampleFormat::Pcm16 as u8 => {
                i16::from_le_bytes([sample[0], sample[1]]) as f32 / 32768.0
            }
            value if value == SampleFormat::Pcm24 as u8 => {
                let word = sample[0] as u32 | (sample[1] as u32) << 8 | (sample[2] as u32) << 16;
                ((word << 8) as i32 >> 8) as f32 / 8_388_608.0
            }
            value if value == SampleFormat::Pcm32 as u8 => {
                let value = i32::from_le_bytes([sample[0], sample[1], sample[2], sample[3]]);
                (value as f64 / 2_147_483_648.0) as f32
            }
            _ => f32::from_le_bytes([sample[0], sample[1], sample[2], sample[3]]),
        }
    }
}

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
    if frames > MAX_FRAME {
        return Err(Error::Rejected(
            "audio voice frame exceeds scratch capacity",
        ));
    }
    let pitch = if voice.input.pitch > 0.0 {
        voice.input.pitch
    } else {
        1.0
    };
    let advance = voice.input.sample_rate as f64 * f64::from(pitch) / f64::from(output_rate);
    let mut walk = Walk::from_voice(voice);
    skip_empty(&mut walk, voice);
    let fraction = voice.fraction;
    let reads = pcm_reads::Reads::capture(voice, memory, walk, frames, fraction, advance)?;
    let mut adpcm_reads = adpcm::Reads::default();
    render_tick(
        &mut walk,
        voice,
        memory,
        frames,
        out,
        reads.as_ref(),
        &mut adpcm_reads,
        advance,
    )?;
    voice.adpcm.history = [walk.cursor.h1, walk.cursor.h2];
    voice.adpcm.buffer = walk.cursor.buffer;
    voice.adpcm.at = walk.cursor.at;
    Ok(())
}

fn render_tick(
    walk: &mut Walk,
    voice: &ServerVoice,
    memory: &GuestMemory,
    frames: usize,
    out: &mut [[f32; MAX_FRAME]; VOICE_CHANNELS],
    reads: Option<&pcm_reads::Reads>,
    adpcm_reads: &mut adpcm::Reads,
    advance: f64,
) -> Result<(), Error> {
    let channels = voice.input.channel_count as usize;
    let mut fraction = voice.fraction;
    for frame in 0..frames {
        for channel in 0..channels.min(VOICE_CHANNELS) {
            let first = sample_at(walk, voice, memory, channel, reads, adpcm_reads)?;
            // Decode the current sample before carrying history into another
            // buffer for interpolation. ADPCM's next buffer depends on it.
            let mut next = *walk;
            step(&mut next, voice);
            let second = sample_at(&mut next, voice, memory, channel, reads, adpcm_reads)?;
            // rubato's two-point linear kernel, `y0 + x * (y1 - y0)`, in f64
            // so the cast to the mix buffer matches the previous blend.
            // Phase, loop jumps and the ADPCM lookahead stay on this walk:
            // a block resampler keeps its own history and would cross a
            // wave-buffer boundary.
            let mixed =
                rubato::interpolation::interp_lin(fraction, &[f64::from(first), f64::from(second)]);
            out[channel][frame] = mixed as f32;
        }
        fraction += advance;
        while fraction >= 1.0 {
            fraction -= 1.0;
            step(walk, voice);
        }
    }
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
    reads: Option<&pcm_reads::Reads>,
    adpcm_reads: &mut adpcm::Reads,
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
            adpcm_reads,
        );
    }
    let Some((address, bytes)) = pcm_address(walk, voice, channel)? else {
        return Ok(0.0);
    };
    let mut sample = [0; 4];
    if let Some(reads) = reads {
        sample = reads.sample(address, bytes)?;
    } else {
        memory.read_into(address, &mut sample[..bytes])?;
    }
    Ok(pcm::normalize(format, &sample[..bytes]))
}

fn pcm_address(
    walk: &Walk,
    voice: &ServerVoice,
    channel: usize,
) -> Result<Option<(u64, usize)>, Error> {
    if walk.ended || walk.index >= 4 || !walk.valid[walk.index] {
        return Ok(None);
    }
    let buffer = &voice.buffers[walk.index];
    let bytes = pcm::width(voice.input.sample_format);
    let channels = voice.input.channel_count as usize;
    if bytes == 0 || channel >= channels {
        return Ok(None);
    }
    let start = u64::try_from(buffer.start)
        .map_err(|_| Error::Rejected("negative PCM wave sample start"))?;
    let at = start
        .checked_add(walk.offset)
        .and_then(|index| index.checked_mul(channels as u64))
        .and_then(|index| index.checked_add(channel as u64))
        .and_then(|index| index.checked_mul(bytes as u64))
        .ok_or(Error::Rejected("PCM wave sample offset wraps"))?;
    if at
        .checked_add(bytes as u64)
        .is_none_or(|end| end > buffer.size)
    {
        return Ok(None);
    }
    let address = buffer
        .address
        .checked_add(at)
        .ok_or(Error::Rejected("PCM wave address wraps"))?;
    Ok(Some((address, bytes)))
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
