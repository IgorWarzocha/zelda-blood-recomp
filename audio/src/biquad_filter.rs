//! Guest biquad (Direct Form II Transposed) executed in Blood (`blood/audio_dsp`).
//!
//! The guest delay update adds the stored denominator coefficients. The transfer
//! function subtracts `a1` and `a2`, so those are the negated denominators.

pub use blood_ffi::audio_dsp::BiquadCoeffs;

#[inline(always)]
pub fn coefficients(numerator: [f32; 3], denominator: [f32; 2]) -> BiquadCoeffs {
    BiquadCoeffs {
        b0: numerator[0],
        b1: numerator[1],
        b2: numerator[2],
        a1: -denominator[0],
        a2: -denominator[1],
        _pad: 0.0,
    }
}

#[inline(always)]
pub fn apply_in_place(state: &mut [f32; 2], coefficients: BiquadCoeffs, samples: &mut [f32]) {
    let mut zb_state = blood_ffi::audio_dsp::BiquadState {
        s1: state[0],
        s2: state[1],
    };
    blood_ffi::audio_dsp::biquad_apply_in_place(&mut zb_state, coefficients, samples);
    state[0] = zb_state.s1;
    state[1] = zb_state.s2;
}

#[inline(always)]
pub fn apply_into(
    state: &mut [f32; 2],
    coefficients: BiquadCoeffs,
    input: &[f32],
    output: &mut [f32],
) {
    let mut zb_state = blood_ffi::audio_dsp::BiquadState {
        s1: state[0],
        s2: state[1],
    };
    blood_ffi::audio_dsp::biquad_apply_into(&mut zb_state, coefficients, input, output);
    state[0] = zb_state.s1;
    state[1] = zb_state.s2;
}
