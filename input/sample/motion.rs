//! 250 Hz sensor thread. With motion off, it feeds nothing.

use std::sync::Once;
use std::thread;
use std::time::Duration;

use crate::clock;
use crate::envset;
use crate::motion::{MotionFusion, switch_frame_from_sdl};
use crate::window::pad::{self, Mode};
use crate::window::pad_read;

pub fn start() {
    static START: Once = Once::new();
    START.call_once(|| {
        if !envset::boolean("MOTION") {
            eprintln!("input: motion off (TOTK_MOTION=0); it can be turned on while the game runs");
        }
        let mode = {
            let mut pad = pad::lock();
            pad_read::read(&mut pad);
            pad.mode
        };
        if mode != Mode::Gamepad {
            return;
        }
        if thread::Builder::new()
            .name("motion".into())
            .spawn(run)
            .is_err()
        {
            eprintln!("input: cannot start the motion thread");
        }
    });
}

fn run() {
    loop {
        thread::sleep(Duration::from_millis(4));
        let sample = {
            let mut pad = pad::lock();
            pad_read::sensors(&mut pad)
        };
        if !envset::boolean("MOTION") {
            continue;
        }
        if let Some((acc, gyro)) = sample {
            let axes = switch_frame_from_sdl(acc, gyro);
            MotionFusion::gamepad().feed(axes.acc_g, axes.gyro_rad_s, clock::monotonic_ns());
        }
    }
}

pub fn enabled() -> bool {
    envset::boolean("MOTION")
}

pub fn available() -> bool {
    let pad = pad::lock();
    pad_read::has_motion(&pad)
}
