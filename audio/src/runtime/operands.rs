//! Retained bounds of the service-published audio operands. Mixing can consume
//! queued buffers but cannot introduce new guest addresses before a service update.

use crate::Renderer;
use crate::audren::{AuxParam, SampleFormat, SinkKind, VoiceRun};

#[derive(Default)]
pub(super) struct Operands {
    pub reads: Vec<(u64, u64)>,
    pub writes: Vec<(u64, u64)>,
}

impl Operands {
    pub fn of(renderer: &Renderer) -> Self {
        let mut out = Self::default();
        for voice in &renderer.voices {
            if voice.input.in_use == 0
                || voice.state != VoiceRun::Started
                || voice.input.sample_rate == 0
                || !(1..=6).contains(&voice.input.channel_count)
            {
                continue;
            }
            let adpcm = voice.input.sample_format == SampleFormat::Adpcm as u8;
            if adpcm && (voice.input.channel_count != 1 || voice.input.extra_size < 32) {
                continue;
            }
            let mut queued = false;
            for (index, buffer) in voice.buffers.iter().enumerate() {
                if !(voice.valid[index] || voice.pending[index]) || buffer.is_empty() {
                    continue;
                }
                queued = true;
                push(&mut out.reads, buffer.address, buffer.size);
                if adpcm && buffer.context_size >= 6 {
                    push(&mut out.reads, buffer.context_address, 6);
                }
            }
            if queued && adpcm {
                push(&mut out.reads, voice.input.extra_address, 32);
            }
        }
        for effect in &renderer.effects {
            if !matches!(effect.kind, 2 | 8) {
                continue;
            }
            let Some(mix) = usize::try_from(effect.mix_id)
                .ok()
                .and_then(|id| renderer.mixes.get(id))
            else {
                continue;
            };
            if mix.in_use == 0 {
                continue;
            }
            let Ok(param) = crate::wire_copy::read_wire::<AuxParam>(&effect.specific) else {
                continue;
            };
            if param.send_info == 0
                || (effect.kind != 8 && param.return_info == 0)
                || param.capacity == 0
                || param.capacity > 16 * 1024 * 1024
                || param.channels == 0
                || param.channels > 24
            {
                continue;
            }
            // Headers contain the counters that select this tick's ring spans.
            // Keep the original ring bound; never predict or replay those atomics.
            let size = 128 + u64::from(param.capacity) * 4;
            push(&mut out.reads, param.send_info, 128);
            push(&mut out.writes, param.send_info, size);
            if effect.kind != 8 {
                push(&mut out.reads, param.return_info, size);
                if let Some(header) = param.return_info.checked_add(64) {
                    push(&mut out.writes, header, 64);
                }
            }
        }
        for sink in &renderer.sinks {
            if sink.in_use == 0 || sink.kind != SinkKind::Circular as u8 {
                continue;
            }
            let Ok(address) = crate::wire_read::u64_at(&sink.name, 0) else {
                continue;
            };
            let Ok(size) = crate::wire_read::u32_at(&sink.name, 8) else {
                continue;
            };
            let Ok(channels) = crate::wire_read::u32_at(&sink.name, 12) else {
                continue;
            };
            if (1..=6).contains(&channels)
                && sink.name[24] == 2
                && size <= 256 * 1024 * 1024
                && size % 2 == 0
            {
                push(&mut out.writes, address, u64::from(size));
            }
        }
        out
    }
}

fn push(ranges: &mut Vec<(u64, u64)>, address: u64, bytes: u64) {
    // The decoder checks each actual sample offset. An oversized declaration
    // must not hide a readable guarded prefix or move its eventual fault forward.
    let bytes = bytes.min(u64::MAX - address);
    if address != 0 && bytes != 0 {
        ranges.push((address, bytes));
    }
}
