//! DSP-ADPCM: 8-byte frames of a predictor byte and fourteen 4-bit samples.
//!
//! `gc_adpcm::Dsp::decode_frame` owns the sample arithmetic. History still
//! crosses one sample at a time. A new buffer restarts from its context, or
//! from the frame boundary with the history already carried. `adpcm_next` in
//! `audio_mixer.c`. The library selects coefficient pair `(header >> 4) & 15`
//! and panics past pair 7, so the header copy it sees has bit 7 cleared. That
//! is the same pair as `(header >> 4) & 7`.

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

pub fn sample(
    cursor: &mut Cursor,
    buffer: &WaveBuffer,
    buffer_index: usize,
    memory: &impl Memory,
    index: u64,
    extra: u64,
    reads: &mut Reads,
) -> Result<f32, Error> {
    let before = *cursor;
    let result = sample_inner(cursor, buffer, buffer_index, memory, index, extra, reads);
    if let Some(trace) = reads.trace.as_mut() {
        trace.record(before, *buffer, buffer_index, index, extra, *cursor, result);
    }
    result
}

fn sample_inner(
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
        // A full frame is one library call. Its fourteen samples stay with this
        // tick's snapshot and are consumed in order. A short tail never reads
        // past the bytes that belong to the requested nibble.
        if at % 14 == 0 && offset.checked_add(8).is_some_and(|end| end <= buffer.size) {
            // The prefix read is the existing DMA. Once that snapshot is
            // resident, the frame is copied from it with no second guest read.
            let mut frame = reads.frame_bytes(buffer, offset);
            let probed = if frame.is_none() {
                let probed = reads.sample_bytes(memory, buffer, offset, 2)?;
                frame = reads.frame_bytes(buffer, offset);
                Some(probed)
            } else {
                None
            };
            if let Some(mut frame) = frame {
                frame[0] &= 0x7f;
                let samples = gc_adpcm::Dsp {
                    hist1: cursor.h1,
                    hist2: cursor.h2,
                    coefficients,
                }
                .decode_frame(frame);
                reads.decoded = Some(reads::Decoded {
                    buffer: cursor.buffer,
                    at,
                    start_h1: cursor.h1,
                    samples,
                });
                continue;
            }
            if let Some([predictor, packed]) = probed {
                step_nibble(cursor, predictor, packed, coefficients, at);
                cursor.at += 1;
                continue;
            }
        }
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
        let [predictor, packed] = reads.sample_bytes(memory, buffer, offset, bytes)?;
        step_nibble(cursor, predictor, packed, coefficients, at);
        cursor.at += 1;
    }
    Ok(cursor.h1 as f32 / 32768.0)
}

fn apply_decoded(decoded: &reads::Decoded, cursor: &mut Cursor, index: u64) -> bool {
    if decoded.buffer != cursor.buffer || cursor.at < decoded.at || cursor.at >= decoded.at + 14 {
        return false;
    }
    let last = index.min(decoded.at + 13);
    let k = (last - decoded.at) as usize;
    cursor.h2 = if k == 0 {
        decoded.start_h1
    } else {
        decoded.samples[k - 1]
    };
    cursor.h1 = decoded.samples[k];
    cursor.at = last + 1;
    true
}

fn step_nibble(
    cursor: &mut Cursor,
    predictor: u8,
    packed: u8,
    coefficients: [i16; 16],
    index: u64,
) {
    let shift = if index & 1 == 1 { 0 } else { 4 };
    let nibble = (packed >> shift) & 15;
    let mut frame = [0u8; 8];
    frame[0] = predictor & 0x7f;
    frame[1] = nibble << 4;
    let decoded = gc_adpcm::Dsp {
        hist1: cursor.h1,
        hist2: cursor.h2,
        coefficients,
    }
    .decode_frame(frame);
    cursor.h2 = cursor.h1;
    cursor.h1 = decoded[0];
}
