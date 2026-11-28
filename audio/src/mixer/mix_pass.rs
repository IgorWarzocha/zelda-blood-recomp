//! One rendered frame: clear, voices, submix fold, final effects, sinks, ring.

use super::fx_run;
use super::fx_state::EffectSlot;
use super::mix_fold;
use super::mix_sink::{self, SinkCursor};
use super::mix_voice;
use super::route::{SplitDest, SplitInfo};
use crate::Error;
use crate::audren::{ChannelIn, EffectIn, MixIn, ServerVoice, SinkIn};
use crate::guest::GuestMemory;

pub struct MixPass<'a> {
    pub memory: &'a mut GuestMemory,
    pub voices: &'a mut [ServerVoice],
    pub channels: &'a [ChannelIn],
    pub mixes: &'a [MixIn],
    pub sinks: &'a [SinkIn],
    pub effects: &'a [EffectIn],
    pub revision: u32,
    pub voice_count: i32,
    pub submix_count: i32,
}

pub struct MixBuffers<'a> {
    pub buf: &'a mut [f32],
    pub frame: usize,
    pub nbuf: i32,
    pub offset: &'a mut [i32],
    pub splits: &'a [SplitInfo],
    pub dests: &'a mut [SplitDest],
    pub slots: &'a mut [EffectSlot],
    pub cursors: &'a mut [SinkCursor],
    pub reported: &'a mut u32,
    pub volume: f32,
    pub rate: i32,
}

pub fn run(buffers: &mut MixBuffers<'_>, pass: &mut MixPass<'_>) -> Result<Vec<f32>, Error> {
    let frame = buffers.frame;
    buffers.buf.fill(0.0);
    let mut at = 0i32;
    let mixes = pass.submix_count + 1;
    for index in 0..mixes.max(0) as usize {
        if index >= buffers.offset.len() {
            return Err(Error::Rejected("audio mix buffer layout"));
        }
        buffers.offset[index] = at;
        if index < pass.mixes.len() && pass.mixes[index].in_use != 0 {
            at += pass.mixes[index].buffer_count;
        }
    }
    if at > buffers.nbuf {
        return Err(Error::Rejected("audio mix buffer layout"));
    }
    mix_voice::mix(
        buffers.buf,
        frame,
        buffers.nbuf,
        buffers.offset,
        pass.voices,
        pass.channels,
        pass.mixes,
        pass.memory,
        buffers.rate,
        pass.voice_count,
        pass.submix_count,
        buffers.splits,
        buffers.dests,
        buffers.reported,
    )?;
    let effect_order = fx_run::EffectOrder::build(pass.effects, buffers.slots.len());
    let mut filtered = vec![0.0; frame];
    mix_fold::fold(
        buffers.buf,
        frame,
        buffers.nbuf,
        buffers.offset,
        pass.mixes,
        pass.submix_count,
        buffers.splits,
        buffers.dests,
        &mut filtered,
        pass.effects,
        &effect_order,
        buffers.slots,
        pass.memory,
        pass.revision,
        buffers.reported,
    )?;
    if !pass.mixes.is_empty() && pass.mixes[0].in_use != 0 {
        fx_run::apply(
            buffers.buf,
            frame,
            buffers.offset,
            0,
            pass.mixes,
            pass.effects,
            &effect_order,
            buffers.slots,
            pass.memory,
            pass.revision,
            buffers.reported,
        )?;
    }
    let _device = mix_sink::write(
        buffers.buf,
        frame,
        buffers.nbuf,
        pass.mixes,
        pass.sinks,
        buffers.cursors,
        pass.memory,
        buffers.reported,
    )?;
    let sink = pass
        .sinks
        .iter()
        .find(|sink| sink.in_use != 0 && sink.kind == 1);
    let mix_volume = if !pass.mixes.is_empty() && pass.mixes[0].in_use != 0 {
        pass.mixes[0].volume
    } else {
        1.0
    };
    Ok(match sink {
        Some(sink) => mix_sink::downmix(
            buffers.buf,
            frame,
            buffers.nbuf,
            sink,
            mix_volume,
            crate::volume::gain(),
            buffers.volume,
        ),
        None => vec![0.0; frame * 2],
    })
}
