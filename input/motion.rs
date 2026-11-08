//! Six-axis fusion for `nn::hid::SixAxisSensorState`.
//!
//! The sensor thread writes and guest threads read. Acceleration is in G as gravity
//! reads (face up, z = −1). Gyro input is radians per second in the Switch controller
//! frame. Reported gyro and angle are revolutions.
#![allow(dead_code, unused_variables)]

/// Samples kept. Reads are newest first.
pub const RING_LEN: usize = 64;

/// No sample for this long: a read returns nothing.
pub const STALE_NS: u64 = 200_000_000;

/// Guest-facing sensor sample. Layout matches the C `MotionState` (`0x60` bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct MotionState {
    pub delta_ns: i64,
    pub sampling: i64,
    pub acc: [f32; 3],
    pub gyro: [f32; 3],
    pub angle: [f32; 3],
    pub direction: [f32; 9],
    /// Bit 0 is connected.
    pub attributes: u32,
    pub reserved: u32,
}

impl MotionState {
    pub const CONNECTED: u32 = 1;
}

const _: () = assert!(std::mem::size_of::<MotionState>() == 0x60);

/// Controller-to-reference orientation and the sample ring.
/// Row `i` of `orientation` is reference axis `i` in controller coordinates.
pub struct MotionFusion {
    ring: [MotionState; RING_LEN],
    produced: u64,
    last_ns: u64,
    /// `produced` at the last restart. Older samples are not read.
    first: u64,
    orientation: [[f64; 3]; 3],
    angle: [f64; 3],
    restart: bool,
}

impl MotionFusion {
    pub fn new() -> Self {
        super::pending("motion")
    }

    /// The gamepad's fusion. The sensor thread feeds it for the life of the process.
    pub fn gamepad() -> &'static Self {
        super::pending("motion")
    }

    pub fn feed(&mut self, acc_g: [f64; 3], gyro_rad_s: [f64; 3], now_ns: u64) {
        super::pending("motion")
    }

    /// Newest first. `0` when nothing arrived within [`STALE_NS`].
    pub fn read(&self, now_ns: u64, out: &mut [MotionState]) -> usize {
        super::pending("motion")
    }

    /// The next sample starts a fresh frame and angle. Sampling numbers continue.
    pub fn restart(&mut self) {
        super::pending("motion")
    }
}

/// Switch-frame acceleration (G, gravity direction) and gyro (radians per second).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SwitchAxes {
    pub acc_g: [f64; 3],
    pub gyro_rad_s: [f64; 3],
}

/// SDL gamepad sensor axes (accelerometer m/s², gyro rad/s) into [`SwitchAxes`].
pub fn switch_frame_from_sdl(acc_m_s2: [f32; 3], gyro_rad_s: [f32; 3]) -> SwitchAxes {
    super::pending("motion")
}
