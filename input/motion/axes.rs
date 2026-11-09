//! SDL gamepad sensor axes into the Switch controller frame.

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
