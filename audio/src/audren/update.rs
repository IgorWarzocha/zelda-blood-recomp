//! One `RequestUpdate`. Section checks and the status reply follow `request_update`.

use std::mem::{offset_of, size_of};

use super::{
    BEHAVIOR_OUT_BYTES, BiquadFloat, ChannelIn, EffectIn, PoolIn, PoolOut, PoolState,
    RENDER_INFO_OUT_BYTES, Renderer, SinkIn, SinkOut, UpdateHeader, VoiceIn, VoiceOut, revision,
    revision_number, voice,
};
use crate::Error;
use crate::mixer::fx_state::EffectSlot;
use crate::wire_copy::{read_wire, write_wire};

const BEHAVIOR_IN: usize = 0x10;
const PERFORMANCE_OUT: usize = 0x10;

pub fn apply(
    renderer: &mut Renderer,
    input: &[u8],
    output: &mut [u8],
    performance_size: usize,
) -> Result<(), Error> {
    if input.len() < size_of::<UpdateHeader>() {
        return Err(Error::Rejected("update input too small"));
    }
    let header: UpdateHeader = read_wire(input)?;
    if header.total as usize > input.len() || (header.total as usize) < size_of::<UpdateHeader>() {
        return Err(Error::Rejected("update total size"));
    }
    let mut at = size_of::<UpdateHeader>();
    let body = &input[..header.total as usize];
    if header.behavior != BEHAVIOR_IN as u32 {
        return Err(Error::Rejected("behavior section size"));
    }
    let behavior = take(body, &mut at, BEHAVIOR_IN, "behavior")?;
    let voices = renderer.parameter.voice_count;
    let effects = renderer.parameter.effect_count;
    let sinks = renderer.parameter.sink_count;
    let mixes = renderer.parameter.submix_count + 1;
    let pools = effects as u32 + 4 * voices as u32;
    if header.memory_pools != pools * size_of::<PoolIn>() as u32 {
        return Err(Error::Rejected("memory pool section size"));
    }
    let pool_bytes = take(body, &mut at, header.memory_pools as usize, "memory pools")?;
    if header.voice_resources % size_of::<ChannelIn>() as u32 != 0
        || header.voice_resources / size_of::<ChannelIn>() as u32 > voices as u32 * 6
    {
        return Err(Error::Rejected("voice channel section size"));
    }
    let channel_bytes = take(
        body,
        &mut at,
        header.voice_resources as usize,
        "voice channels",
    )?;
    let float_voices = revision_number(header.revision) >= 15;
    let voice_stride = if float_voices {
        0x188
    } else {
        size_of::<VoiceIn>()
    };
    if header.voices != voices as u32 * voice_stride as u32 {
        return Err(Error::Rejected("voice section size"));
    }
    let voice_bytes = take(body, &mut at, header.voices as usize, "voices")?;
    if header.effects != effects as u32 * size_of::<EffectIn>() as u32 {
        return Err(Error::Rejected("effect section size"));
    }
    let effect_bytes = take(body, &mut at, header.effects as usize, "effects")?;
    let splitter_bytes = take(body, &mut at, header.splitters as usize, "splitters")?;
    let mix_bytes = take(body, &mut at, header.mixes as usize, "mixes")?;
    if header.sinks != sinks as u32 * size_of::<SinkIn>() as u32 {
        return Err(Error::Rejected("sink section size"));
    }
    let sink_bytes = take(body, &mut at, header.sinks as usize, "sinks")?;
    take(body, &mut at, header.performance as usize, "performance")?;
    take(body, &mut at, header.render_info as usize, "render info")?;
    if at != body.len() {
        return Err(Error::Rejected("unconsumed update input"));
    }
    if !renderer.update_logged {
        renderer.update_logged = true;
        eprintln!(
            "audren: update REV{} sizes behavior={} pools={} voices={} channels={} effects={} mixes={} sinks={} perf={} splitters={} render={} total={} out={} perf_out={}",
            revision_number(header.revision),
            header.behavior,
            header.memory_pools,
            header.voices,
            header.voice_resources,
            header.effects,
            header.mixes,
            header.sinks,
            header.performance,
            header.splitters,
            header.render_info,
            header.total,
            output.len(),
            performance_size
        );
    }
    renderer.revision = header.revision;
    let mut flags = [0u8; 8];
    flags.copy_from_slice(&behavior[8..16]);
    renderer.behavior_flags = u64::from_le_bytes(flags);
    apply_channels(renderer, channel_bytes)?;
    apply_voices(renderer, voice_bytes, voice_stride, float_voices)?;
    apply_effects(renderer, effect_bytes)?;
    let revision = renderer.revision;
    let effects = renderer.effects.clone();
    renderer.mixer.update_effects(revision, &effects)?;
    renderer.mixer.load_splitters(revision, splitter_bytes)?;
    crate::mixer::route::update_mixes(mix_bytes, &mut renderer.mixes, mixes)?;
    apply_sinks(renderer, sink_bytes)?;
    write_output(renderer, pool_bytes, output)
}

fn take<'a>(
    bytes: &'a [u8],
    at: &mut usize,
    len: usize,
    what: &'static str,
) -> Result<&'a [u8], Error> {
    let end = at.checked_add(len).ok_or(Error::Rejected(what))?;
    if end > bytes.len() {
        return Err(Error::Rejected(what));
    }
    let slice = &bytes[*at..end];
    *at = end;
    Ok(slice)
}

fn apply_channels(renderer: &mut Renderer, bytes: &[u8]) -> Result<(), Error> {
    let stride = size_of::<ChannelIn>();
    // The SDK addresses channel resources by row. An unused row publishes
    // only in_use; its ID and gains can still belong to an earlier update.
    for (index, chunk) in bytes.chunks_exact(stride).enumerate() {
        let channel: ChannelIn = read_wire(chunk)?;
        let slot = renderer
            .channels
            .get_mut(index)
            .ok_or(Error::Rejected("channel resource index"))?;
        if channel.in_use == 0 {
            slot.in_use = 0;
        } else {
            *slot = channel;
        }
    }
    Ok(())
}

fn apply_voices(
    renderer: &mut Renderer,
    bytes: &[u8],
    stride: usize,
    float_voices: bool,
) -> Result<(), Error> {
    for (index, chunk) in bytes.chunks_exact(stride).enumerate() {
        // Only a live voice supplies an ID. The SDK clears an unused slot by
        // row, without writing its other fields (often a stale ID of zero).
        if chunk[offset_of!(VoiceIn, in_use)] & 1 == 0 {
            let slot = renderer
                .voices
                .get_mut(index)
                .ok_or(Error::Rejected("voice index out of range"))?;
            slot.input.in_use = 0;
            continue;
        }
        let (voice, biquads) = voice_record(chunk, float_voices)?;
        let slot = renderer
            .voices
            .get_mut(voice.id as usize)
            .ok_or(Error::Rejected("voice id out of range"))?;
        voice::apply(slot, voice)?;
        slot.use_float_biquads = float_voices;
        if float_voices {
            slot.float_biquads = biquads;
        }
    }
    Ok(())
}

fn voice_record(bytes: &[u8], float_voices: bool) -> Result<(VoiceIn, [BiquadFloat; 2]), Error> {
    if !float_voices {
        return Ok((read_wire(bytes)?, [BiquadFloat::default(); 2]));
    }
    let mut image = [0u8; size_of::<VoiceIn>()];
    let prefix = bytes
        .get(..0x24)
        .ok_or(Error::Rejected("voice section size"))?;
    let tail = bytes
        .get(0x54..0x188)
        .ok_or(Error::Rejected("voice section size"))?;
    image[..0x24].copy_from_slice(prefix);
    image[0x3c..].copy_from_slice(tail);
    let biquads: [BiquadFloat; 2] = read_wire(&bytes[0x24..0x54])?;
    for biquad in biquads {
        if biquad.enable == 0 {
            continue;
        }
        if biquad.numerator.iter().any(|value| !value.is_finite()) {
            return Err(Error::Rejected("voice biquad numerator"));
        }
        if biquad.denominator.iter().any(|value| !value.is_finite()) {
            return Err(Error::Rejected("voice biquad denominator"));
        }
    }
    Ok((read_wire(&image)?, biquads))
}

fn apply_effects(renderer: &mut Renderer, bytes: &[u8]) -> Result<(), Error> {
    for (effect, slot) in bytes
        .chunks(size_of::<EffectIn>())
        .zip(renderer.effects.iter_mut())
    {
        *slot = read_wire(effect)?;
    }
    Ok(())
}

fn apply_sinks(renderer: &mut Renderer, bytes: &[u8]) -> Result<(), Error> {
    for (sink, slot) in bytes
        .chunks(size_of::<SinkIn>())
        .zip(renderer.sinks.iter_mut())
    {
        *slot = read_wire(sink)?;
    }
    Ok(())
}

fn write_output(
    renderer: &mut Renderer,
    pool_bytes: &[u8],
    output: &mut [u8],
) -> Result<(), Error> {
    let voices = renderer.parameter.voice_count;
    let effects = renderer.parameter.effect_count;
    let sinks = renderer.parameter.sink_count;
    let pools = effects as u32 + 4 * voices as u32;
    let effect_out = if revision_number(renderer.revision) >= 9 {
        0x90
    } else {
        0x10
    };
    let rev = revision_number(renderer.revision);
    let mut header = UpdateHeader {
        revision: revision(if rev >= 1 { rev } else { 1 }),
        memory_pools: pools * size_of::<PoolOut>() as u32,
        voices: voices as u32 * size_of::<VoiceOut>() as u32,
        effects: effects as u32 * effect_out,
        sinks: sinks as u32 * size_of::<SinkOut>() as u32,
        performance: PERFORMANCE_OUT as u32,
        behavior: BEHAVIOR_OUT_BYTES,
        render_info: RENDER_INFO_OUT_BYTES,
        ..zero_header()
    };
    header.total = size_of::<UpdateHeader>() as u32
        + header.memory_pools
        + header.voices
        + header.effects
        + header.sinks
        + header.performance
        + header.behavior
        + header.render_info;
    if header.total as usize > output.len() {
        return Err(Error::Rejected("update output size"));
    }
    output.fill(0);
    write_wire(&header, output)?;
    let mut at = size_of::<UpdateHeader>();
    for (index, chunk) in pool_bytes.chunks(size_of::<PoolIn>()).enumerate() {
        let mut pool: PoolIn = read_wire(chunk)?;
        pool.state = match PoolState::from_wire(pool.state) {
            Some(PoolState::RequestAttach) => PoolState::Attached as u32,
            Some(PoolState::RequestDetach) => PoolState::Detached as u32,
            _ => pool.state,
        };
        if index < renderer.pools.len() {
            renderer.pools[index] = pool;
        }
        write_wire(
            &PoolOut {
                state: pool.state,
                pad: [0; 3],
            },
            &mut output[at..],
        )?;
        at += size_of::<PoolOut>();
    }
    for voice in renderer.voices.iter().take(voices as usize) {
        let status = VoiceOut {
            played_samples: voice.played,
            wave_buffers_consumed: voice.consumed,
            voice_drops: voice.drops,
        };
        write_wire(&status, &mut output[at..])?;
        at += size_of::<VoiceOut>();
    }
    let enabled: Vec<u8> = renderer
        .effects
        .iter()
        .take(effects as usize)
        .map(|effect| effect.enabled)
        .collect();
    for (index, flag) in enabled.iter().enumerate() {
        output[at] = if *flag != 0 { 3 } else { 4 };
        if effect_out > 16 {
            write_effect_statistics(
                renderer.mixer.effect_slot(index),
                &mut output[at + 16..at + effect_out as usize],
            );
        }
        at += effect_out as usize;
    }
    let circular: Vec<bool> = renderer
        .sinks
        .iter()
        .take(sinks as usize)
        .map(|sink| sink.kind == super::SinkKind::Circular as u8)
        .collect();
    for (index, is_circular) in circular.iter().enumerate() {
        let mut status = SinkOut {
            last_written_offset: 0,
            pad0: 0,
            pad1: [0; 3],
        };
        if *is_circular {
            status.last_written_offset = renderer.mixer.sink_written(index as i32)?;
        }
        write_wire(&status, &mut output[at..])?;
        at += size_of::<SinkOut>();
    }
    at += PERFORMANCE_OUT + BEHAVIOR_OUT_BYTES as usize;
    output[at..at + 8].copy_from_slice(&renderer.elapsed_frames.to_le_bytes());
    Ok(())
}

fn zero_header() -> UpdateHeader {
    UpdateHeader {
        revision: 0,
        behavior: 0,
        memory_pools: 0,
        voices: 0,
        voice_resources: 0,
        effects: 0,
        mixes: 0,
        sinks: 0,
        performance: 0,
        splitters: 0,
        render_info: 0,
        reserved: [0; 4],
        total: 0,
    }
}

// Copy limiter and compressor statistics to the SDK effect status record.
fn write_effect_statistics(slot: Option<&EffectSlot>, output: &mut [u8]) {
    let Some(slot) = slot else { return };
    if slot.kind == 9 {
        if let Some(dsp) = &slot.dsp {
            dsp.statistics(output);
        }
        return;
    }
    if slot.kind != 7 || output.len() < 48 {
        return;
    }
    for (index, value) in slot.peak.iter().enumerate() {
        output[index * 4..index * 4 + 4].copy_from_slice(&value.to_le_bytes());
    }
    for (index, value) in slot.minimum.iter().enumerate() {
        let at = 24 + index * 4;
        output[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }
}
