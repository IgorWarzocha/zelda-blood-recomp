//! Apply one client voice record. `update_voice` in `runtime/audren.c`.

use super::{PlayState, ServerVoice, VoiceIn, VoiceRun, WAVE_BUFFERS, WaveBuffer};

pub fn reset(voice: &mut ServerVoice) {
    voice.valid = [false; WAVE_BUFFERS];
    voice.pending = [false; WAVE_BUFFERS];
    voice.state = VoiceRun::Stopped;
    voice.flush = 0;
    voice.flush_from = 0;
    voice.index = 0;
    voice.offset = 0;
    voice.fraction = 0.0;
    voice.loops_done = 0;
    voice.played = 0;
    voice.consumed = 0;
    voice.adpcm = Default::default();
    voice.biquad_state = [[[0.0; 2]; 6]; 2];
}

pub fn apply(voice: &mut ServerVoice, input: VoiceIn) -> Result<(), crate::Error> {
    if input.is_new != 0 || input.in_use == 0 {
        reset(voice);
    }
    voice.input = input;
    voice.use_float_biquads = false;
    if input.in_use == 0 {
        return Ok(());
    }
    if input.wave_buffer_index as usize >= WAVE_BUFFERS {
        return Err(crate::Error::Rejected("wave buffer index"));
    }
    if input.is_new != 0 {
        voice.index = u32::from(input.wave_buffer_index);
    }
    if input.play_state == PlayState::Started as u8 {
        voice.state = VoiceRun::Started;
    } else if input.play_state == PlayState::Paused as u8 {
        voice.state = VoiceRun::Paused;
    } else if voice.state != VoiceRun::Stopped {
        voice.state = VoiceRun::Stopping;
    }
    for index in 0..WAVE_BUFFERS {
        let wave: WaveBuffer = input.wave_buffers[index];
        if wave.sent == 0 {
            voice.buffers[index] = wave;
            voice.pending[index] = true;
        }
    }
    voice.flush = voice
        .flush
        .wrapping_add(u32::from(input.flush_wave_buffer_count));
    voice.flush_from = u32::from(input.wave_buffer_index);
    if input.clear_voice_drop != 0 {
        voice.drops = 0;
    }
    Ok(())
}
