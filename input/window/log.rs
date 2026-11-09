//! SDL error text. The pointer is only valid until the next error on this thread.

use std::ffi::{CStr, c_char};

pub fn sdl_error() -> String {
    // Safety: SDL_GetError returns a thread-local C string owned by SDL.
    let ptr = sdl3_sys::error::SDL_GetError();
    c_string(ptr)
}

pub fn c_string(ptr: *const c_char) -> String {
    if ptr.is_null() {
        return String::new();
    }
    // Safety: `ptr` is a non-null C string owned by SDL for this call.
    unsafe { CStr::from_ptr(ptr) }
        .to_string_lossy()
        .into_owned()
}
