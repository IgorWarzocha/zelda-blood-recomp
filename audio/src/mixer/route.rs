//! Splitter records and the mix-section parser. `splitters_update` and
//! `audio_mixer_update_routing`.

use crate::Error;
use crate::audren::{BIQUADS, Biquad, BiquadFloat, MIX_BUSES, MixIn};
use crate::wire_read::{self, f32_at, i32_at, u32_at};

pub const UNUSED: u32 = 0xffff_ffff;
const HEAD_MAGIC: u32 = 0x4844_4e53;
const INFO_MAGIC: u32 = 0x4944_4e53;
const DEST_MAGIC: u32 = 0x4444_4e53;

#[derive(Clone, Debug)]
pub struct SplitInfo {
    pub ids: Vec<i32>,
}

impl SplitInfo {
    pub fn empty() -> Self {
        Self { ids: Vec::new() }
    }
}

#[derive(Clone, Debug)]
pub struct SplitDest {
    pub volume: [f32; MIX_BUSES],
    pub destination: i32,
    pub used: bool,
    pub biquads: [BiquadFloat; BIQUADS],
    pub state: [[f32; 2]; BIQUADS],
}

impl SplitDest {
    pub fn empty() -> Self {
        Self {
            volume: [0.0; MIX_BUSES],
            destination: 0,
            used: false,
            biquads: [BiquadFloat::default(); BIQUADS],
            state: [[0.0; 2]; BIQUADS],
        }
    }
}

pub fn filter<'a>(dest: &'a mut SplitDest, input: &'a [f32], scratch: &'a mut [f32]) -> &'a [f32] {
    if dest.biquads[0].enable == 0 && dest.biquads[1].enable == 0 {
        return input;
    }
    let frames = input.len().min(scratch.len());
    scratch[..frames].copy_from_slice(&input[..frames]);
    for index in 0..BIQUADS {
        if dest.biquads[index].enable == 0 {
            continue;
        }
        let biquad = dest.biquads[index];
        crate::biquad_filter::apply_in_place(
            &mut dest.state[index],
            crate::biquad_filter::coefficients(biquad.numerator, biquad.denominator),
            &mut scratch[..frames],
        );
    }
    &scratch[..frames]
}

pub fn update_splitters(
    revision: u32,
    bytes: &[u8],
    splits: &mut [SplitInfo],
    dests: &mut [SplitDest],
) -> Result<(), Error> {
    if bytes.is_empty() {
        return Ok(());
    }
    if bytes.len() < 0x20 {
        return Err(Error::Rejected("audio splitter section header"));
    }
    let infos = u32_at(bytes, 4)?;
    let destinations = u32_at(bytes, 8)?;
    if u32_at(bytes, 0)? != HEAD_MAGIC {
        return Err(Error::Rejected("audio splitter header magic (SNDH)"));
    }
    let mut at = 0x20usize;
    for _ in 0..infos {
        if at + 16 > bytes.len() {
            return Err(Error::Rejected("audio splitter info overruns section"));
        }
        let magic = u32_at(bytes, at)?;
        let id = u32_at(bytes, at + 4)? as usize;
        let count = u32_at(bytes, at + 12)?;
        at += 16;
        if magic != INFO_MAGIC
            || id >= splits.len()
            || count as usize > dests.len()
            || at + 4 * count as usize > bytes.len()
        {
            return Err(Error::Rejected("audio splitter info (SNDI)"));
        }
        let mut ids = Vec::with_capacity(count.max(1) as usize);
        for index in 0..count {
            let dest = i32_at(bytes, at + 4 * index as usize)?;
            if dest < 0 || dest as usize >= dests.len() {
                return Err(Error::Rejected("audio splitter destination id"));
            }
            ids.push(dest);
        }
        splits[id].ids = ids;
        at += 4 * count as usize + 12;
        if at > bytes.len() {
            return Err(Error::Rejected(
                "audio splitter info padding overruns section",
            ));
        }
    }
    let rev = (revision >> 24).wrapping_sub(b'0' as u32);
    let stride = if rev >= 15 {
        0xa8
    } else if rev >= 12 {
        0x90
    } else {
        0x70
    };
    for _ in 0..destinations {
        if at > bytes.len() || stride > bytes.len() - at {
            return Err(Error::Rejected(
                "audio splitter destination overruns section",
            ));
        }
        let record = &bytes[at..at + stride];
        at += stride;
        parse_destination(rev, record, dests)?;
    }
    if bytes.len() - at < 16 {
        at = bytes.len();
    }
    if at != bytes.len() {
        return Err(Error::Rejected("audio splitter section size"));
    }
    Ok(())
}

fn parse_destination(rev: u32, record: &[u8], dests: &mut [SplitDest]) -> Result<(), Error> {
    if u32_at(record, 0)? != DEST_MAGIC {
        return Err(Error::Rejected("audio splitter destination (SNDD)"));
    }
    let id = u32_at(record, 4)? as usize;
    if id >= dests.len() {
        return Err(Error::Rejected("audio splitter destination (SNDD)"));
    }
    let mut volume = [0.0; MIX_BUSES];
    for (index, slot) in volume.iter_mut().enumerate() {
        *slot = f32_at(record, 8 + index * 4)?;
    }
    let destination = i32_at(record, 0x68)?;
    let used_at = if rev >= 15 {
        0x9c
    } else if rev >= 12 {
        0x84
    } else {
        0x6c
    };
    let used = record.get(used_at).copied().unwrap_or(0) != 0;
    let dest = &mut dests[id];
    dest.volume = volume;
    dest.destination = destination;
    dest.used = used;
    for filter in 0..BIQUADS {
        let biquad = biquad_at(rev, record, filter)?;
        if biquad.enable == 0 || dest.biquads[filter].enable == 0 || !dest.used {
            dest.state[filter] = [0.0; 2];
        }
        dest.biquads[filter] = biquad;
    }
    Ok(())
}

fn biquad_at(rev: u32, record: &[u8], filter: usize) -> Result<BiquadFloat, Error> {
    let mut biquad = BiquadFloat::default();
    if rev >= 15 {
        let at = 0x6c + filter * 0x18;
        biquad.enable = *record.get(at).unwrap_or(&0);
        for index in 0..3 {
            biquad.numerator[index] = f32_at(record, at + 4 + index * 4)?;
        }
        for index in 0..2 {
            biquad.denominator[index] = f32_at(record, at + 16 + index * 4)?;
        }
    } else if rev >= 12 {
        let at = 0x6c + filter * 12;
        let raw = Biquad {
            enable: *record.get(at).unwrap_or(&0),
            pad: 0,
            numerator: [
                i16_at(record, at + 2)?,
                i16_at(record, at + 4)?,
                i16_at(record, at + 6)?,
            ],
            denominator: [i16_at(record, at + 8)?, i16_at(record, at + 10)?],
        };
        biquad.enable = raw.enable;
        for index in 0..3 {
            biquad.numerator[index] = f32::from(raw.numerator[index]) / 16384.0;
        }
        for index in 0..2 {
            biquad.denominator[index] = f32::from(raw.denominator[index]) / 16384.0;
        }
    }
    if biquad.enable != 0
        && (!biquad.numerator.iter().all(|v| v.is_finite())
            || !biquad.denominator.iter().all(|v| v.is_finite()))
    {
        return Err(Error::Rejected("audio splitter nonfinite coefficient"));
    }
    Ok(biquad)
}

fn i16_at(bytes: &[u8], at: usize) -> Result<i16, Error> {
    wire_read::i16_at(bytes, at)
}

// Full mix tables and the dirty 0xCAFEBABE update header.
const DIRTY_MAGIC: u32 = 0xcafe_babe;

pub(crate) fn update_mixes(bytes: &[u8], mixes: &mut [MixIn], mix_count: i32) -> Result<(), Error> {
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
