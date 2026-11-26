//! DSP-ADPCM: 8-byte frames of a predictor byte and fourteen 4-bit samples.
//!
//! History crosses samples. A new buffer restarts from its context, or from the
//! frame boundary with the history already carried. `adpcm_next` in `audio_mixer.c`.

use crate::Error;
use crate::audren::WaveBuffer;
use crate::guest::GuestMemory;
mod capture;
#[cfg(feature = "adpcm-perf")]
pub(crate) mod perf;
mod reads;
pub(crate) use reads::Reads;

pub(crate) trait Memory {
    fn read_into(&self, address: u64, out: &mut [u8]) -> Result<(), Error>;
}
impl Memory for GuestMemory {
    fn read_into(&self, address: u64, out: &mut [u8]) -> Result<(), Error> {
        GuestMemory::read_into(self, address, out)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cursor {
    pub h1: i16,
    pub h2: i16,
    pub buffer: i32,
    pub at: u64,
}

pub fn sample<const CAPTURE: bool>(
    cursor: &mut Cursor,
    buffer: &WaveBuffer,
    buffer_index: usize,
    memory: &impl Memory,
    index: u64,
    extra: u64,
    reads: &mut Reads,
) -> Result<f32, Error> {
    if CAPTURE {
        let before = *cursor;
        let result =
            sample_inner::<true>(cursor, buffer, buffer_index, memory, index, extra, reads);
        let trace = reads
            .trace
            .as_mut()
            .expect("capture selected for this voice tick");
        trace.record(before, *buffer, buffer_index, index, extra, *cursor, result);
        result
    } else {
        sample_inner::<false>(cursor, buffer, buffer_index, memory, index, extra, reads)
    }
}

fn sample_inner<const CAPTURE: bool>(
    cursor: &mut Cursor,
    buffer: &WaveBuffer,
    buffer_index: usize,
    memory: &impl Memory,
    index: u64,
    extra: u64,
    reads: &mut Reads,
) -> Result<f32, Error> {
    let coefficients = reads.coefficients(memory, extra)?;
    if cursor.buffer != buffer_index as i32 || cursor.at > index + 1 {
        // The retained frame was decoded from the history this reset replaces.
        reads.decoded = None;
        cursor.buffer = buffer_index as i32;
        if buffer.context_address != 0 && buffer.context_size >= 6 {
            let context = reads.context(memory, buffer.context_address)?;
            cursor.h1 = i16::from_le_bytes([context[2], context[3]]);
            cursor.h2 = i16::from_le_bytes([context[4], context[5]]);
            cursor.at = buffer.start as u64;
        } else {
            let start = buffer.start as u64;
            cursor.at = start - start % 14;
        }
        if index < cursor.at {
            cursor.at = index;
        }
    }
    while cursor.at <= index {
        if reads
            .decoded
            .as_ref()
            .is_some_and(|decoded| apply_decoded(decoded, cursor, index))
        {
            continue;
        }
        let at = cursor.at;
        let offset = (at / 14) * 8;
        let bytes = 2 + (at % 14) as usize / 2;
        if offset
            .checked_add(bytes as u64)
            .is_none_or(|end| end > buffer.size)
        {
            eprintln!(
                "audio: ADPCM bounds slot={buffer_index} requested={index} cursor={at} frame_offset={offset} read_bytes={bytes} history=[{},{}] wave={buffer:?}",
                cursor.h1, cursor.h2
            );
            return Err(Error::Rejected("ADPCM sample outside wave buffer"));
        }
        match reads.sample_bytes::<CAPTURE>(memory, buffer, offset, bytes, at % 14 == 0)? {
            reads::SampleBytes::Frame(mut frame) => {
                frame[0] &= 0x7f;
                let start = [cursor.h1, cursor.h2];
                let samples = gc_adpcm::Dsp {
                    hist1: start[0],
                    hist2: start[1],
                    coefficients,
                }
                .decode_frame(frame);
                let decoded = reads::Decoded {
                    buffer: cursor.buffer,
                    at,
                    start,
                    samples,
                };
                advance_decoded(&decoded, cursor, index);
                reads.decoded = Some(decoded);
            }
            reads::SampleBytes::Prefix([predictor, packed]) => {
                step_nibble(cursor, predictor, packed, &coefficients, at);
                cursor.at += 1;
            }
        }
    }
    Ok(cursor.h1 as f32 / 32768.0)
}

fn apply_decoded(decoded: &reads::Decoded, cursor: &mut Cursor, index: u64) -> bool {
    if decoded.buffer != cursor.buffer || cursor.at < decoded.at || cursor.at >= decoded.at + 14 {
        return false;
    }
    // Lookahead decodes with a separate cursor. Matching position alone
    // doesn't prove the same history after a loop or context restart.
    if history_at(decoded, (cursor.at - decoded.at) as usize) != [cursor.h1, cursor.h2] {
        return false;
    }
    advance_decoded(decoded, cursor, index);
    true
}

fn advance_decoded(decoded: &reads::Decoded, cursor: &mut Cursor, index: u64) {
    let last = index.min(decoded.at + 13);
    [cursor.h1, cursor.h2] = history_at(decoded, (last - decoded.at) as usize + 1);
    cursor.at = last + 1;
}

fn history_at(decoded: &reads::Decoded, n: usize) -> [i16; 2] {
    match n {
        0 => decoded.start,
        1 => [decoded.samples[0], decoded.start[0]],
        _ => [decoded.samples[n - 1], decoded.samples[n - 2]],
    }
}

fn step_nibble(
    cursor: &mut Cursor,
    predictor: u8,
    packed: u8,
    coefficients: &[i16; 16],
    index: u64,
) {
    // Only one sample was observed. A padded library call would decode
    // thirteen unused samples for every narrow read.
    let scale = 1_i64 << (predictor & 15);
    let pair = ((predictor >> 4) & 7) as usize * 2;
    let shift = if index & 1 == 1 { 0 } else { 4 };
    let code = i64::from((packed >> shift) & 15);
    let code = if code >= 8 { code - 16 } else { code };
    let sum = code * scale * 2048
        + 1024
        + i64::from(coefficients[pair]) * i64::from(cursor.h1)
        + i64::from(coefficients[pair + 1]) * i64::from(cursor.h2);
    let decoded = (sum >> 11).clamp(i64::from(i16::MIN), i64::from(i16::MAX)) as i16;
    cursor.h2 = cursor.h1;
    cursor.h1 = decoded;
}
