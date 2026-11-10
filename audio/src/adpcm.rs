//! DSP-ADPCM: 8-byte frames of a predictor byte and fourteen 4-bit samples.
//!
//! History crosses samples. A new buffer restarts from its context, or from the
//! frame boundary with the history already carried. `adpcm_next` in `audio_mixer.c`.

use crate::Error;
use crate::audren::WaveBuffer;
use crate::guest::GuestMemory;

#[derive(Clone, Copy, Debug)]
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
    memory: &GuestMemory,
    index: u64,
    extra: u64,
) -> Result<f32, Error> {
    let mut coef = [0i16; 16];
    {
        let mut bytes = [0; 32];
        memory.read_into(extra, &mut bytes)?;
        for (slot, chunk) in coef.iter_mut().zip(bytes.chunks_exact(2)) {
            *slot = i16::from_le_bytes([chunk[0], chunk[1]]);
        }
    }
    if cursor.buffer != buffer_index as i32 || cursor.at > index + 1 {
        cursor.buffer = buffer_index as i32;
        if buffer.context_address != 0 && buffer.context_size >= 6 {
            let mut context = [0; 6];
            memory.read_into(buffer.context_address, &mut context)?;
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
        if offset.checked_add(8).is_none_or(|end| end > buffer.size) {
            return Err(Error::Rejected("ADPCM sample outside wave buffer"));
        }
        let address = buffer
            .address
            .checked_add(offset)
            .ok_or(Error::Rejected("ADPCM wave address wraps"))?;
        let mut frame = [0; 8];
        memory.read_into(address, &mut frame)?;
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
