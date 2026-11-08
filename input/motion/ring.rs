//! Sample ring. The sensor thread writes; guest threads read the newest first.

use std::sync::{Mutex, OnceLock};

use super::integrate::{align, integrate};
use super::state::{MotionState, RING_LEN, STALE_NS};

pub struct MotionFusion {
    inner: Mutex<Inner>,
}

struct Inner {
    ring: [MotionState; RING_LEN],
    produced: u64,
    last_ns: u64,
    first: u64,
    orientation: [[f64; 3]; 3],
    angle: [f64; 3],
    restart: bool,
}

impl MotionFusion {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(Inner {
                ring: [zeroed(); RING_LEN],
                produced: 0,
                last_ns: 0,
                first: 0,
                orientation: [[0.0; 3]; 3],
                angle: [0.0; 3],
                restart: true,
            }),
        }
    }

    pub fn gamepad() -> &'static Self {
        static GLOBAL: OnceLock<MotionFusion> = OnceLock::new();
        GLOBAL.get_or_init(Self::new)
    }

    pub fn feed(&self, acc_g: [f64; 3], gyro_rad_s: [f64; 3], now_ns: u64) {
        let mut inner = lock(&self.inner);
        let mut dt = if inner.last_ns != 0 && now_ns > inner.last_ns {
            (now_ns - inner.last_ns) as f64 / 1e9
        } else {
            0.004
        };
        if dt > 0.05 {
            dt = 0.004;
        }
        inner.last_ns = now_ns;
        if inner.restart {
            align(&mut inner.orientation, acc_g);
            inner.angle = [0.0; 3];
            inner.restart = false;
        } else {
            integrate(&mut inner.orientation, gyro_rad_s, acc_g, dt);
        }
        let mut sample = zeroed();
        sample.delta_ns = (dt * 1e9) as i64;
        sample.sampling = inner.produced as i64 + 1;
        sample.attributes = MotionState::CONNECTED;
        for axis in 0..3 {
            let revolutions = gyro_rad_s[axis] / (2.0 * std::f64::consts::PI);
            inner.angle[axis] += revolutions * dt;
            sample.acc[axis] = acc_g[axis] as f32;
            sample.gyro[axis] = revolutions as f32;
            sample.angle[axis] = inner.angle[axis] as f32;
            for column in 0..3 {
                sample.direction[axis * 3 + column] = inner.orientation[column][axis] as f32;
            }
        }
        inner.ring[(inner.produced % RING_LEN as u64) as usize] = sample;
        inner.produced += 1;
    }

    pub fn read(&self, now_ns: u64, out: &mut [MotionState]) -> usize {
        if out.is_empty() {
            return 0;
        }
        let inner = lock(&self.inner);
        let fresh = inner.produced > inner.first && now_ns.saturating_sub(inner.last_ns) < STALE_NS;
        if !fresh {
            return 0;
        }
        let have = (inner.produced - inner.first).min(RING_LEN as u64) as usize;
        let count = have.min(out.len());
        for index in 0..count {
            let slot = inner.produced - 1 - index as u64;
            out[index] = inner.ring[(slot % RING_LEN as u64) as usize];
        }
        count
    }

    pub fn restart(&self) {
        let mut inner = lock(&self.inner);
        inner.restart = true;
        inner.first = inner.produced;
        inner.last_ns = 0;
        inner.angle = [0.0; 3];
    }
}

fn zeroed() -> MotionState {
    MotionState {
        delta_ns: 0,
        sampling: 0,
        acc: [0.0; 3],
        gyro: [0.0; 3],
        angle: [0.0; 3],
        direction: [0.0; 9],
        attributes: 0,
        reserved: 0,
    }
}

fn lock(mutex: &Mutex<Inner>) -> std::sync::MutexGuard<'_, Inner> {
    mutex.lock().unwrap_or_else(|err| err.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn face_up_rest_points_controller_z_up() {
        let fusion = MotionFusion::new();
        fusion.feed([0.0, 0.0, -1.0], [0.0, 0.0, 0.0], 1_000);
        let mut out = [zeroed()];
        assert_eq!(fusion.read(1_000, &mut out), 1);
        assert!((out[0].acc[2] + 1.0).abs() < 1e-5);
        assert!((out[0].direction[8] - 1.0).abs() < 1e-5);
        fusion.restart();
        assert_eq!(fusion.read(1_000, &mut out), 0);
    }
}
