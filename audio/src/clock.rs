//! Voice flush, stop, and the sample clock. `voices_prepare` and `advance_voice`.

use crate::audren::{ServerVoice, VoiceRun};

pub fn prepare(voices: &mut [ServerVoice]) {
    for voice in voices {
        if voice.input.in_use == 0 {
            continue;
        }
        flush(voice);
        if voice.state == VoiceRun::Stopping {
            stop(voice);
            continue;
        }
        if voice.state == VoiceRun::Started {
            accept_pending(voice);
            skip_empty(voice);
        }
    }
}

fn flush(voice: &mut ServerVoice) {
    if voice.flush == 0 {
        return;
    }
    let mut index = (voice.flush_from & 3) as usize;
    for _ in 0..voice.flush {
        voice.pending[index] = false;
        if voice.valid[index] {
            voice.valid[index] = false;
            voice.consumed += 1;
            voice.index = (voice.index + 1) & 3;
            voice.offset = 0;
            voice.loops_done = 0;
        }
        index = (index + 1) & 3;
    }
    voice.flush = 0;
}

fn stop(voice: &mut ServerVoice) {
    for index in 0..4 {
        if voice.valid[index] {
            voice.consumed += 1;
            voice.index = (voice.index + 1) & 3;
        }
        voice.valid[index] = false;
        voice.pending[index] = false;
    }
    voice.offset = 0;
    voice.played = 0;
    voice.fraction = 0.0;
    voice.loops_done = 0;
    voice.state = VoiceRun::Stopped;
}

fn accept_pending(voice: &mut ServerVoice) {
    for index in 0..4 {
        if !voice.pending[index] {
            continue;
        }
        voice.pending[index] = false;
        voice.valid[index] = true;
        if index as u32 == voice.index {
            voice.offset = 0;
            voice.loops_done = 0;
            // A ring slot is not a buffer identity. Reusing the current slot
            // must initialise the decoder even if its sample offset matches.
            voice.adpcm.buffer = -1;
        }
    }
}

fn skip_empty(voice: &mut ServerVoice) {
    while voice.index < 4 {
        let index = voice.index as usize;
        if !voice.valid[index] || !voice.buffers[index].is_empty() {
            break;
        }
        let endless = voice.buffers[index].looped != 0 && voice.buffers[index].loop_count < 0;
        if endless {
            break;
        }
        let end = voice.buffers[index].end_of_stream != 0;
        voice.valid[index] = false;
        voice.consumed += 1;
        voice.offset = 0;
        voice.loops_done = 0;
        voice.index = (voice.index + 1) & 3;
        if end {
            voice.played = 0;
            break;
        }
    }
}

pub fn advance(voices: &mut [ServerVoice], seconds: f64) {
    for voice in voices {
        advance_one(voice, seconds);
    }
}

fn advance_one(voice: &mut ServerVoice, seconds: f64) {
    if voice.input.in_use == 0 || voice.state != VoiceRun::Started || voice.input.sample_rate == 0 {
        return;
    }
    let pitch = if voice.input.pitch > 0.0 {
        f64::from(voice.input.pitch)
    } else {
        1.0
    };
    let want = voice.fraction + seconds * f64::from(voice.input.sample_rate) * pitch;
    let mut samples = want as u64;
    voice.fraction = want - samples as f64;
    while samples > 0 && (voice.index as usize) < 4 && voice.valid[voice.index as usize] {
        let index = voice.index as usize;
        let buffer = voice.buffers[index];
        let length = (buffer.end - buffer.start) as u64;
        let left = length.saturating_sub(voice.offset);
        let step = samples.min(left);
        voice.offset += step;
        voice.played += step;
        samples -= step;
        if voice.offset < length {
            break;
        }
        if buffer.looped != 0 && (buffer.loop_count < 0 || voice.loops_done < buffer.loop_count) {
            voice.loops_done += 1;
            voice.offset = if buffer.loop_start > buffer.start && buffer.loop_start < buffer.end {
                (buffer.loop_start - buffer.start) as u64
            } else {
                0
            };
            continue;
        }
        let end = buffer.end_of_stream != 0;
        voice.valid[index] = false;
        voice.consumed += 1;
        voice.offset = 0;
        voice.loops_done = 0;
        voice.index = (voice.index + 1) & 3;
        if end {
            voice.played = 0;
            break;
        }
        skip_empty(voice);
    }
}
