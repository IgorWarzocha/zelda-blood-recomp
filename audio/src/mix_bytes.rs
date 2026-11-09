//! Mix-section bytes. Full tables and the dirty `0xCAFEBABE` header.

use crate::Error;
use crate::audren::{MIX_BUSES, MixIn};
use crate::wire_read::{f32_at, i32_at, u32_at};

const DIRTY_MAGIC: u32 = 0xcafe_babe;

pub fn load(bytes: &[u8], mixes: &mut [MixIn], mix_count: i32) -> Result<(), Error> {
    let record = std::mem::size_of::<MixIn>();
    if bytes.len() == mix_count as usize * record {
        for (index, chunk) in bytes.chunks(record).enumerate() {
            if index < mixes.len() {
                mixes[index] = one(chunk)?;
            }
        }
        return Ok(());
    }
    if bytes.len() >= 0x20 && (bytes.len() - 0x20) % record == 0 {
        if u32_at(bytes, 0)? != DIRTY_MAGIC {
            return Err(Error::Rejected("audio dirty mix header"));
        }
        let count = u32_at(bytes, 4)? as usize;
        if count * record != bytes.len() - 0x20 {
            return Err(Error::Rejected("audio dirty mix header"));
        }
        for index in 0..count {
            let mix = one(&bytes[0x20 + index * record..0x20 + (index + 1) * record])?;
            if mix.mix_id < 0 || mix.mix_id >= mix_count || mix.mix_id as usize >= mixes.len() {
                return Err(Error::Rejected("audio mix id"));
            }
            mixes[mix.mix_id as usize] = mix;
        }
        return Ok(());
    }
    Err(Error::Rejected("audio mix section size"))
}

fn one(bytes: &[u8]) -> Result<MixIn, Error> {
    let mut mix = MixIn::default();
    mix.volume = f32_at(bytes, 0)?;
    mix.sample_rate = u32_at(bytes, 4)?;
    mix.buffer_count = i32_at(bytes, 8)?;
    mix.in_use = *bytes.get(12).unwrap_or(&0);
    mix.dirty = *bytes.get(13).unwrap_or(&0);
    mix.mix_id = i32_at(bytes, 16)?;
    mix.effect_count = u32_at(bytes, 20)?;
    mix.node_id = u32_at(bytes, 24)?;
    for row in 0..MIX_BUSES {
        for column in 0..MIX_BUSES {
            mix.mix[row][column] = f32_at(bytes, 36 + (row * MIX_BUSES + column) * 4)?;
        }
    }
    let tail = 36 + MIX_BUSES * MIX_BUSES * 4;
    mix.dest_mix_id = i32_at(bytes, tail)?;
    mix.dest_splitter_id = u32_at(bytes, tail + 4)?;
    Ok(mix)
}
