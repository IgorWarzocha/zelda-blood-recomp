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
    let coef = reads.coefficients(memory, extra)?;
    if cursor.buffer != buffer_index as i32 || cursor.at > index + 1 {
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
        let at = cursor.at;
        let offset = (at / 14) * 8;
        // The final DSP frame need not contain all fourteen samples. Only the
        // header and the byte containing this nibble belong to this read.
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
        let frame = reads.frame(memory, buffer, offset, bytes)?;
        decode_one(cursor, &frame, &coef, at % 14);
        cursor.at += 1;
    }
    Ok(cursor.h1 as f32 / 32768.0)
}

fn decode_one(cursor: &mut Cursor, data: &[u8], coef: &[i16], index: u64) {
    let nibble = index % 14;
    let predictor = data[0];
    let scale = 1i32 << (predictor & 15);
    let which = ((predictor >> 4) & 7) as usize;
    let packed = data[1 + nibble as usize / 2];
    let shift = if nibble & 1 == 1 { 0 } else { 4 };
    let mut code = ((packed >> shift) & 15) as i32;
    if code >= 8 {
        code -= 16;
    }
    let mut sample = code as i64 * scale as i64 * 2048
        + 1024
        + coef[which * 2] as i64 * cursor.h1 as i64
        + coef[which * 2 + 1] as i64 * cursor.h2 as i64;
    sample >>= 11;
    sample = sample.clamp(-32768, 32767);
    cursor.h2 = cursor.h1;
    cursor.h1 = sample as i16;
}
