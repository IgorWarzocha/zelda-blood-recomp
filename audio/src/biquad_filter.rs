//! Guest biquad via [`biquad::DirectForm2Transposed`].
//!
//! The guest delay update adds the stored denominator coefficients. The crate's
//! transfer function subtracts `a1` and `a2`, so those are the negated
//! denominators. History stays in the caller's two delays.

use biquad::{Biquad, Coefficients, DirectForm2Transposed};

#[inline(always)]
pub fn coefficients(numerator: [f32; 3], denominator: [f32; 2]) -> Coefficients<f32> {
    Coefficients {
        b0: numerator[0],
        b1: numerator[1],
        b2: numerator[2],
        a1: -denominator[0],
        a2: -denominator[1],
    }
}

#[inline(always)]
pub fn apply_in_place(state: &mut [f32; 2], coefficients: Coefficients<f32>, samples: &mut [f32]) {
    let mut filter = DirectForm2Transposed::new(coefficients);
    filter.s1 = state[0];
    filter.s2 = state[1];
    for sample in samples {
        *sample = filter.run(*sample);
    }
    state[0] = filter.s1;
    state[1] = filter.s2;
}

#[inline(always)]
pub fn apply_into(
    state: &mut [f32; 2],
    coefficients: Coefficients<f32>,
    input: &[f32],
    output: &mut [f32],
) {
    let mut filter = DirectForm2Transposed::new(coefficients);
    filter.s1 = state[0];
    filter.s2 = state[1];
    for (out, sample) in output.iter_mut().zip(input) {
        *out = filter.run(*sample);
    }
    state[0] = filter.s1;
    state[1] = filter.s2;
}
