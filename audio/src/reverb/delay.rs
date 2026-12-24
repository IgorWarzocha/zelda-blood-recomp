//! Integer delay line for the Nintendo reverb networks.
//! `dasp_ring_buffer` owns the storage and wrap. Callers own lengths, taps and allpass gain.

use blood_ffi::audio_dsp::{BiquadCoeffs, BiquadDf1State, biquad_df1_step, biquad_df1_step_4};
use dasp_ring_buffer::Fixed;

/// Direct Form I biquad backed by Blood `audio_dsp::biquad_df1_step`.
#[derive(Clone, Debug)]
pub(crate) struct OnePole {
    pub(crate) coeffs: BiquadCoeffs,
    pub(crate) state: BiquadDf1State,
}

impl OnePole {
    #[inline]
    pub(crate) fn reset_state(&mut self) {
        self.state = BiquadDf1State::default();
    }

    #[inline]
    pub(crate) fn run(&mut self, input: f32) -> f32 {
        biquad_df1_step(&mut self.state, &self.coeffs, input)
    }
}

/// Steps 4 independent `OnePole` filters in a single Blood FFI call.
#[inline]
pub(crate) fn run4(filters: &mut [OnePole; 4], inputs: [f32; 4]) -> [f32; 4] {
    let mut states = [
        filters[0].state,
        filters[1].state,
        filters[2].state,
        filters[3].state,
    ];
    let coeffs = [
        filters[0].coeffs,
        filters[1].coeffs,
        filters[2].coeffs,
        filters[3].coeffs,
    ];
    let out = biquad_df1_step_4(&mut states, &coeffs, &inputs);
    for i in 0..4 {
        filters[i].state = states[i];
    }
    out
}

#[derive(Clone, Debug)]
pub(crate) struct DelayLine {
    delay: usize,
    data: Fixed<Box<[f32]>>,
}

impl DelayLine {
    pub(crate) fn new(max_delay: usize) -> Self {
        let cap = max_delay.max(1);
        Self {
            delay: cap,
            data: Fixed::from(vec![0.0; cap].into_boxed_slice()),
        }
    }

    pub(crate) fn max(&self) -> usize {
        self.data.len()
    }

    pub(crate) fn delay(&self) -> usize {
        self.delay
    }

    /// Active length in samples. Samples already stored stay in the line.
    pub(crate) fn set(&mut self, delay: usize) {
        self.delay = delay.min(self.data.len());
    }

    /// Sample written `samples_ago` pushes ago. `0` is the most recent sample.
    #[inline]
    pub(crate) fn at(&self, samples_ago: usize) -> f32 {
        let ago = samples_ago.clamp(1, self.data.len());
        *self.data.get(self.data.len() - ago)
    }

    #[inline]
    pub(crate) fn read(&self) -> f32 {
        self.at(self.delay.max(1))
    }

    #[inline]
    pub(crate) fn write(&mut self, value: f32) {
        self.data.push(value);
    }

    #[inline]
    pub(crate) fn update(&mut self, value: f32) -> f32 {
        let out = self.read();
        self.write(value);
        out
    }

    /// `offset` matches the reference tap: samples ago are `sample + offset`.
    #[inline]
    pub(crate) fn tap(&self, sample: usize, offset: i32) -> f32 {
        let ago = sample as i64 + i64::from(offset);
        if ago <= 0 {
            self.at(1)
        } else {
            self.at(ago as usize)
        }
    }

    /// `y = d + gain * (x - gain * d)`, then `x - gain * d` is stored.
    #[inline]
    pub(crate) fn allpass(&mut self, x: f32, gain: f32) -> f32 {
        let delayed = self.read();
        let v = x - gain * delayed;
        self.write(v);
        delayed + gain * v
    }
}

pub(crate) fn passthrough() -> OnePole {
    OnePole {
        coeffs: BiquadCoeffs {
            a1: 0.0,
            a2: 0.0,
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            _pad: 0.0,
        },
        state: BiquadDf1State::default(),
    }
}

/// Set one-pole coefficients without changing the filter history.
pub(crate) fn retune(filter: &mut OnePole, b0: f32, b1: f32, feedback: f32) {
    filter.coeffs = BiquadCoeffs {
        a1: -feedback,
        a2: 0.0,
        b0,
        b1,
        b2: 0.0,
        _pad: 0.0,
    };
}
