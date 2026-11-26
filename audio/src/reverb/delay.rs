//! Integer delay line for the Nintendo reverb networks.
//! `dasp_ring_buffer` owns the storage and wrap. Callers own lengths, taps and allpass gain.

use biquad::{Biquad, Coefficients, DirectForm1};
use dasp_ring_buffer::Fixed;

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

pub(super) fn samples(khz: u32, ms: f32) -> usize {
    (khz as f32 * ms).round_ties_even() as usize
}

pub(crate) fn passthrough() -> DirectForm1<f32> {
    DirectForm1::new(Coefficients {
        a1: 0.0,
        a2: 0.0,
        b0: 1.0,
        b1: 0.0,
        b2: 0.0,
    })
}

/// One-pole `y = b0*x + b1*x_prev + feedback*y_prev`, then clear the filter state.
pub(crate) fn retune(filter: &mut DirectForm1<f32>, b0: f32, b1: f32, feedback: f32) {
    filter.update_coefficients(Coefficients {
        a1: -feedback,
        a2: 0.0,
        b0,
        b1,
        b2: 0.0,
    });
    filter.reset_state();
}
