//! `TOTK_TEST_PAD=<lx>,<ly>,<rx>,<ry>` attaches a virtual gamepad before the first scan.

use sdl3_sys::gamepad::{
    SDL_GAMEPAD_AXIS_COUNT, SDL_GAMEPAD_AXIS_LEFTX, SDL_GAMEPAD_AXIS_LEFTY,
    SDL_GAMEPAD_AXIS_RIGHTX, SDL_GAMEPAD_AXIS_RIGHTY, SDL_GAMEPAD_BUTTON_COUNT,
};
use sdl3_sys::joystick::{
    SDL_AttachVirtualJoystick, SDL_JOYSTICK_TYPE_GAMEPAD, SDL_OpenJoystick,
    SDL_SetJoystickVirtualAxis, SDL_VirtualJoystickDesc,
};

use super::log::sdl_error;
use super::pad::Pad;
use crate::envset;

pub fn attach_test_pad(pad: &mut Pad) {
    let Some(text) = envset::get("TEST_PAD") else {
        return;
    };
    let mut values = [0i32; 4];
    let parts: Vec<_> = text.split(',').collect();
    if parts.len() != 4
        || parts.iter().enumerate().any(|(index, part)| {
            part.trim()
                .parse()
                .map(|value| values[index] = value)
                .is_err()
        })
    {
        eprintln!("input: TOTK_TEST_PAD={text} is not <lx>,<ly>,<rx>,<ry>; no test gamepad");
        return;
    }
    let mut desc = SDL_VirtualJoystickDesc::default();
    desc.r#type = SDL_JOYSTICK_TYPE_GAMEPAD.0 as u16;
    desc.naxes = SDL_GAMEPAD_AXIS_COUNT.0 as u16;
    desc.nbuttons = SDL_GAMEPAD_BUTTON_COUNT.0 as u16;
    desc.name = c"TotK test gamepad".as_ptr();
    let id = unsafe { SDL_AttachVirtualJoystick(&desc) };
    let joy = if id.0 == 0 {
        std::ptr::null_mut()
    } else {
        unsafe { SDL_OpenJoystick(id) }
    };
    if joy.is_null() {
        eprintln!("input: test gamepad not attached ({})", sdl_error());
        return;
    }
    pad.joy = joy as usize;
    let axes = [
        SDL_GAMEPAD_AXIS_LEFTX,
        SDL_GAMEPAD_AXIS_LEFTY,
        SDL_GAMEPAD_AXIS_RIGHTX,
        SDL_GAMEPAD_AXIS_RIGHTY,
    ];
    for (axis, value) in axes.into_iter().zip(values) {
        let clamped = value.clamp(i16::MIN as i32, i16::MAX as i32) as i16;
        unsafe { SDL_SetJoystickVirtualAxis(joy, axis.0, clamped) };
    }
    eprintln!(
        "input: test gamepad attached, sticks at {},{} {},{}",
        values[0], values[1], values[2], values[3]
    );
}
