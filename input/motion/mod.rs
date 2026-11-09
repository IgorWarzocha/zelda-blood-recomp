//! Six-axis fusion for `nn::hid::SixAxisSensorState`.
//!
//! Acceleration is in G as gravity reads (face up, z = −1). Gyro input is
//! radians per second in the Switch controller frame. Reported gyro and angle
//! are revolutions.

mod axes;
mod integrate;
mod ring;
mod state;

pub use axes::{SwitchAxes, switch_frame_from_sdl};
pub use ring::MotionFusion;
pub use state::{MotionState, RING_LEN, STALE_NS};
