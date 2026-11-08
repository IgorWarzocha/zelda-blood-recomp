//! Wire sizes from `runtime/audren.h`.

use super::*;

const _: () = {
    use std::mem::{offset_of, size_of};

    assert!(size_of::<Parameter>() == 0x34);
    assert!(size_of::<UpdateHeader>() == 0x40);
    assert!(size_of::<ChannelIn>() == 0x70);
    assert!(size_of::<BiquadFloat>() == 0x18);
    assert!(size_of::<WaveBuffer>() == 0x38);
    assert!(size_of::<VoiceIn>() == 0x170);
    assert!(size_of::<VoiceInRev15>() == 0x188);
    assert!(size_of::<MixIn>() == 0x930);
    assert!(size_of::<SinkIn>() == 0x140);
    assert!(size_of::<EffectIn>() == 0xc0);
    assert!(size_of::<LimiterParam>() == 68);
    assert!(offset_of!(AuxParam, send_info) == 64);
};
