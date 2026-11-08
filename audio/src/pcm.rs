//! PCM sample widths and normalization. `fmt_bytes` and the PCM arm of `sample_at`.

use crate::audren::SampleFormat;

pub fn width(format: u8) -> usize {
    match format {
        value if value == SampleFormat::Pcm8 as u8 => 1,
        value if value == SampleFormat::Pcm16 as u8 => 2,
        value if value == SampleFormat::Pcm24 as u8 => 3,
        value if value == SampleFormat::Pcm32 as u8 || value == SampleFormat::PcmF32 as u8 => 4,
        _ => 0,
    }
}

pub fn normalize(format: u8, sample: &[u8]) -> f32 {
    match format {
        value if value == SampleFormat::Pcm8 as u8 => sample[0] as i8 as f32 / 128.0,
        value if value == SampleFormat::Pcm16 as u8 => {
            i16::from_le_bytes([sample[0], sample[1]]) as f32 / 32768.0
        }
        value if value == SampleFormat::Pcm24 as u8 => {
            let word = sample[0] as u32 | (sample[1] as u32) << 8 | (sample[2] as u32) << 16;
            ((word << 8) as i32 >> 8) as f32 / 8_388_608.0
        }
        value if value == SampleFormat::Pcm32 as u8 => {
            let value = i32::from_le_bytes([sample[0], sample[1], sample[2], sample[3]]);
            (value as f64 / 2_147_483_648.0) as f32
        }
        _ => f32::from_le_bytes([sample[0], sample[1], sample[2], sample[3]]),
    }
}
