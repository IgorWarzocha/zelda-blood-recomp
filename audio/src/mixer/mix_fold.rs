//! Submix order and the fold into each destination. `mix_order` in `audio_mixer.c`.

use super::fx_run;
use super::fx_state::EffectSlot;
use super::mix_voice::{accumulate, route_ok};
use super::route::{self, SplitDest, SplitInfo, UNUSED};
use crate::Error;
use crate::audren::{EffectIn, MIX_BUSES, MixIn};
use crate::guest::GuestMemory;

pub fn fold(
    buf: &mut [f32],
    frame: usize,
    nbuf: i32,
    offset: &[i32],
    mixes: &[MixIn],
    submix_count: i32,
    splits: &[SplitInfo],
    dests: &mut [SplitDest],
    filtered: &mut [f32],
    effects: &[EffectIn],
    effect_order: &fx_run::EffectOrder,
    slots: &mut [EffectSlot],
    memory: &mut GuestMemory,
    revision: u32,
    reported: &mut u32,
) -> Result<(), Error> {
    let order = order(mixes, submix_count, splits, dests)?;
    let mut input_scratch = [0.0f32; crate::voice::MAX_FRAME];
    let mut gained_scratch = [0.0f32; crate::voice::MAX_FRAME];
    for mix_id in order {
        fx_run::apply(
            buf,
            frame,
            offset,
            mix_id,
            mixes,
            effects,
            effect_order,
            slots,
            memory,
            revision,
            reported,
        )?;
        let source = offset[mix_id as usize];
        let mix = &mixes[mix_id as usize];
        if mix.dest_splitter_id != UNUSED && (mix.dest_splitter_id as usize) < splits.len() {
            fold_split(
                buf,
                frame,
                nbuf,
                offset,
                source,
                mix,
                mixes,
                submix_count,
                &splits[mix.dest_splitter_id as usize],
                dests,
                filtered,
                &mut input_scratch[..frame],
                &mut gained_scratch[..frame],
            )?;
        } else if route_ok(mixes, submix_count, mix.dest_mix_id) {
            let dest = mix.dest_mix_id as usize;
            let buffers = mix.buffer_count.min(MIX_BUSES as i32);
            let dest_buffers = mixes[dest].buffer_count.min(MIX_BUSES as i32);
            for channel in 0..buffers {
                copy_channel(buf, frame, source + channel, &mut input_scratch[..frame]);
                for bus in 0..dest_buffers {
                    let gain = mix.mix[channel as usize][bus as usize] * mix.volume;
                    accumulate(
                        buf,
                        frame,
                        nbuf,
                        offset[dest] + bus,
                        &input_scratch[..frame],
                        gain,
                    );
                }
            }
        }
    }
    Ok(())
}

fn fold_split(
    buf: &mut [f32],
    frame: usize,
    nbuf: i32,
    offset: &[i32],
    source: i32,
    mix: &MixIn,
    mixes: &[MixIn],
    submix_count: i32,
    split: &SplitInfo,
    dests: &mut [SplitDest],
    filtered: &mut [f32],
    input: &mut [f32],
    gained: &mut [f32],
) -> Result<(), Error> {
    let buffers = mix.buffer_count.min(MIX_BUSES as i32) as usize;
    for channel in 0..buffers {
        let mut index = channel;
        while index < split.ids.len() {
            let id = split.ids[index] as usize;
            index += buffers;
            if id >= dests.len()
                || !dests[id].used
                || !route_ok(mixes, submix_count, dests[id].destination)
            {
                continue;
            }
            copy_channel(buf, frame, source + channel as i32, input);
            let dest_id = dests[id].destination;
            let len = {
                let source = route::filter(&mut dests[id], input, filtered);
                gained[..source.len()].copy_from_slice(source);
                source.len()
            };
            let dest_buffers = mixes[dest_id as usize].buffer_count.min(MIX_BUSES as i32);
            blood_ffi::audio_dsp::mix_accumulate_buses_f32(
                buf,
                &gained[..len],
                &dests[id].volume,
                mix.volume,
                offset[dest_id as usize],
                dest_buffers,
                frame,
                nbuf,
            );
        }
    }
    Ok(())
}

fn copy_channel(buf: &[f32], frame: usize, buffer: i32, out: &mut [f32]) {
    let start = buffer.max(0) as usize * frame;
    out.copy_from_slice(&buf[start..start + frame]);
}

fn order(
    mixes: &[MixIn],
    submix_count: i32,
    splits: &[SplitInfo],
    dests: &[SplitDest],
) -> Result<Vec<i32>, Error> {
    let count = submix_count + 1;
    if count < 1 || count > 256 {
        return Err(Error::Rejected("audio submix routing count"));
    }
    let count = count as usize;
    let mut edges = [[0u32; 8]; 256];
    let mut incoming = [0u16; 256];
    let mut active = 0;
    for source in 1..count {
        if source >= mixes.len() || mixes[source].in_use == 0 {
            continue;
        }
        active += 1;
        let mix = &mixes[source];
        if mix.dest_splitter_id != UNUSED && (mix.dest_splitter_id as usize) < splits.len() {
            for id in &splits[mix.dest_splitter_id as usize].ids {
                if let Some(dest) = dests.get(*id as usize) {
                    if dest.used {
                        edge(
                            mixes,
                            submix_count,
                            source,
                            dest.destination,
                            &mut edges,
                            &mut incoming,
                        );
                    }
                }
            }
        } else {
            edge(
                mixes,
                submix_count,
                source,
                mix.dest_mix_id,
                &mut edges,
                &mut incoming,
            );
        }
    }
    let mut order = Vec::new();
    for source in 1..count {
        if source < mixes.len() && mixes[source].in_use != 0 && incoming[source] == 0 {
            order.push(source as i32);
        }
    }
    let mut at = 0;
    while at < order.len() {
        let source = order[at] as usize;
        for dest in 1..count {
            let bit = 1u32 << (dest & 31);
            if edges[source][dest >> 5] & bit != 0 {
                incoming[dest] -= 1;
                if incoming[dest] == 0 {
                    order.push(dest as i32);
                }
            }
        }
        at += 1;
    }
    if order.len() != active {
        return Err(Error::Rejected("audio submix routing cycle"));
    }
    Ok(order)
}

fn edge(
    mixes: &[MixIn],
    submix_count: i32,
    source: usize,
    dest: i32,
    edges: &mut [[u32; 8]; 256],
    incoming: &mut [u16; 256],
) {
    if dest <= 0 || !route_ok(mixes, submix_count, dest) {
        return;
    }
    let dest = dest as usize;
    let bit = 1u32 << (dest & 31);
    if edges[source][dest >> 5] & bit == 0 {
        edges[source][dest >> 5] |= bit;
        incoming[dest] += 1;
    }
}
