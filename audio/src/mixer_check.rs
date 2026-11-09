use super::*;
use crate::GuestMemory;
use crate::audren::{ChannelIn, SampleFormat, ServerVoice, SinkIn, SinkKind, VoiceRun};
use crate::route::UNUSED;

#[test]
fn pcm_voice_reaches_the_stereo_ring() {
    let mut parameter = Parameter::default();
    parameter.sample_rate = 48_000;
    parameter.sample_count = 4;
    parameter.mix_buffer_count = 1;
    parameter.voice_count = 1;
    parameter.sink_count = 1;
    let mut mixer = Mixer::closed();
    mixer.open(&parameter, true).unwrap();
    let mut voice = ServerVoice::default();
    voice.input.in_use = 1;
    voice.input.sample_format = SampleFormat::Pcm16 as u8;
    voice.input.sample_rate = 48_000;
    voice.input.channel_count = 1;
    voice.input.pitch = 1.0;
    voice.input.volume = 1.0;
    voice.input.mix_id = 0;
    voice.input.splitter_id = UNUSED;
    voice.input.channel_ids[0] = 0;
    voice.buffers[0].address = 0x1000;
    voice.buffers[0].size = 8;
    voice.buffers[0].end = 4;
    voice.valid[0] = true;
    voice.state = VoiceRun::Started;
    let mut channel = ChannelIn::default();
    channel.mix[0] = 1.0;
    let mut mix = MixIn::default();
    mix.in_use = 1;
    mix.buffer_count = 1;
    mix.volume = 1.0;
    let mut sink = SinkIn::default();
    sink.kind = SinkKind::Device as u8;
    sink.in_use = 1;
    sink.input_count = 1;
    let mut memory = GuestMemory::new();
    memory.map(0x1000, vec![0x00, 0x40, 0x00, 0x40, 0x00, 0x40, 0x00, 0x40]);
    let mut voices = vec![voice];
    let channels = vec![channel];
    let mixes = vec![mix];
    let sinks = vec![sink];
    let effects: [EffectIn; 0] = [];
    mixer
        .render(
            4.0 / 48_000.0,
            &mut MixPass {
                memory: &mut memory,
                voices: &mut voices,
                channels: &channels,
                mixes: &mixes,
                sinks: &sinks,
                effects: &effects,
                revision: 0,
                voice_count: 1,
                submix_count: 0,
            },
        )
        .unwrap();
    assert_eq!(mixer.latest().len(), 8);
    assert!(
        mixer
            .latest()
            .iter()
            .all(|sample| (*sample - 0.5).abs() < 1.0e-4)
    );
}

#[test]
fn closed_mixer_paces_on_the_timer() {
    let mut mixer = Mixer::closed();
    assert_eq!(mixer.pace(0).unwrap(), Pace::Timer);
    assert!(
        mixer
            .open(
                &Parameter {
                    sample_count: 0,
                    ..Parameter::default()
                },
                false
            )
            .is_err()
    );
}
