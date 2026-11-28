//! Six-axis fusion for `nn::hid::SixAxisSensorState`.
//!
//! Acceleration is in G as gravity reads (face up, z = −1). Gyro input is
//! radians per second in the Switch controller frame. Reported gyro and angle
//! are revolutions.


pub use axes::{SwitchAxes, switch_frame_from_sdl};
pub use ring::MotionFusion;
pub use state::{MotionState, RING_LEN, STALE_NS};

mod axes {
// SDL gamepad sensor axes into the Switch controller frame.

use sdl3_sys::sensor::SDL_STANDARD_GRAVITY;

/// Switch-frame acceleration (G, gravity direction) and gyro (radians per second).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SwitchAxes {
    pub acc_g: [f64; 3],
    pub gyro_rad_s: [f64; 3],
}

pub fn switch_frame_from_sdl(acc_m_s2: [f32; 3], gyro_rad_s: [f32; 3]) -> SwitchAxes {
    let gravity = f64::from(SDL_STANDARD_GRAVITY);
    SwitchAxes {
        acc_g: [
            -f64::from(acc_m_s2[0]) / gravity,
            f64::from(acc_m_s2[2]) / gravity,
            -f64::from(acc_m_s2[1]) / gravity,
        ],
        gyro_rad_s: [
            f64::from(gyro_rad_s[0]),
            -f64::from(gyro_rad_s[2]),
            f64::from(gyro_rad_s[1]),
        ],
    }
}
}

mod state {
// Guest-facing `nn::hid::SixAxisSensorState`. Layout is the C struct, `0x60` bytes.

pub const RING_LEN: usize = 64;
pub const STALE_NS: u64 = 200_000_000;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct MotionState {
    pub delta_ns: i64,
    pub sampling: i64,
    pub acc: [f32; 3],
    pub gyro: [f32; 3],
    pub angle: [f32; 3],
    pub direction: [f32; 9],
    pub attributes: u32,
    pub reserved: u32,
}

impl MotionState {
    pub const CONNECTED: u32 = 1;
}

const _: () = assert!(std::mem::size_of::<MotionState>() == 0x60);
}

mod integrate {
// Gyro integration with a gravity correction while the controller is not accelerating.
//
// The 0.15 g gate and the 0.5 rate gain are the guest correction. `ahrs` 0.8
// Mahony and Madgwick correct every non-zero sample through a quaternion and
// have no accelerometer reset, so they do not replace this step. glam supplies
// the vectors, the Rodrigues increment and the basis rebuild.

use glam::{DMat3, DVec3};

pub fn align(orientation: &mut DMat3, acc: DVec3) {
    let length = acc.length();
    let mut up = DVec3::Z;
    let mut x = DVec3::X;
    if length > 0.5 {
        up = -acc / length;
    }
    if up.x.abs() > 0.9 {
        x = DVec3::Y;
    }
    *orientation = orthonormalize(DMat3::from_rows(x, DVec3::ZERO, up));
}

pub fn integrate(orientation: &mut DMat3, gyro: DVec3, acc: DVec3, dt: f64) {
    let mut rate = gyro;
    let length = acc.length();
    if (length - 1.0).abs() < 0.15 {
        let measured = acc / length;
        rate += measured.cross(-row_z(orientation)) * 0.5;
    }
    let speed = rate.length();
    let theta = speed * dt;
    if theta < 1e-12 {
        return;
    }
    let spin = DMat3::from_axis_angle(rate / speed, theta);
    *orientation = orthonormalize(*orientation * spin);
}

fn orthonormalize(orientation: DMat3) -> DMat3 {
    let up = row_z(&orientation).normalize();
    let x = row_x(&orientation);
    let right = (x - up * x.dot(up)).normalize();
    DMat3::from_rows(right, up.cross(right), up)
}

fn row_x(orientation: &DMat3) -> DVec3 {
    DVec3::new(
        orientation.x_axis.x,
        orientation.y_axis.x,
        orientation.z_axis.x,
    )
}

fn row_z(orientation: &DMat3) -> DVec3 {
    DVec3::new(
        orientation.x_axis.z,
        orientation.y_axis.z,
        orientation.z_axis.z,
    )
}
}

mod ring {
// Sample ring. The sensor thread writes; guest threads read the newest first.

use std::sync::{Mutex, OnceLock};

use glam::{DMat3, DVec3};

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
    orientation: DMat3,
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
                orientation: DMat3::ZERO,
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
        let acc = DVec3::from(acc_g);
        let gyro = DVec3::from(gyro_rad_s);
        if inner.restart {
            align(&mut inner.orientation, acc);
            inner.angle = [0.0; 3];
            inner.restart = false;
        } else {
            integrate(&mut inner.orientation, gyro, acc, dt);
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
        }
        // Guest `direction` is the column-major body basis.
        for (slot, value) in sample.direction.iter_mut().zip(inner.orientation.as_ref()) {
            *slot = *value as f32;
        }
        let index = (inner.produced % RING_LEN as u64) as usize;
        inner.ring[index] = sample;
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
}
