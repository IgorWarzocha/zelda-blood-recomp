//! Typed samples from existing real CPU-visible image readbacks, not new reads.
use vk::graphics::api::Format as F;

fn half(bits: u16) -> f32 {
    let sign = u32::from(bits & 0x8000) << 16;
    let exponent = u32::from((bits >> 10) & 31);
    let mantissa = u32::from(bits & 1023);
    if exponent == 0 {
        let magnitude = mantissa as f32 * f32::from_bits(0x33800000); // 2^-24
        return if sign == 0 { magnitude } else { -magnitude };
    }
    f32::from_bits(
        sign | (if exponent == 31 { 255 } else { exponent + 112 } << 23) | (mantissa << 13),
    )
}

pub(super) fn sample_stats(format: F, bytes: &[u8]) -> String {
    let (channels, size) = match format {
        F::R16_SFLOAT => (1, 2),
        F::R16G16_SFLOAT => (2, 2),
        F::R16G16B16A16_SFLOAT => (4, 2),
        F::R32_SFLOAT | F::D32_SFLOAT => (1, 4),
        F::R32G32_SFLOAT => (2, 4),
        F::R32G32B32A32_SFLOAT => (4, 4),
        _ => return String::new(),
    };
    let texels = bytes.len() / (channels * size);
    let stride = texels.div_ceil(16384).max(1);
    let mut min = [f32::INFINITY; 4];
    let mut max = [f32::NEG_INFINITY; 4];
    let mut finite = [0usize; 4];
    let mut nan = [0usize; 4];
    let mut infinite = [0usize; 4];
    for pixel in bytes.chunks_exact(channels * size).step_by(stride) {
        for channel in 0..channels {
            let at = channel * size;
            let value = if size == 2 {
                half(u16::from_le_bytes(pixel[at..at + 2].try_into().unwrap()))
            } else {
                f32::from_le_bytes(pixel[at..at + 4].try_into().unwrap())
            };
            if value.is_finite() {
                finite[channel] += 1;
                min[channel] = min[channel].min(value);
                max[channel] = max[channel].max(value);
            } else if value.is_nan() {
                nan[channel] += 1;
            } else {
                infinite[channel] += 1;
            }
        }
    }
    format!(
        " float_sample_stride_texels={stride} finite={:?} finite_min={:?} finite_max={:?} nan={:?} infinite={:?}",
        &finite[..channels],
        &min[..channels],
        &max[..channels],
        &nan[..channels],
        &infinite[..channels]
    )
}
