//! Wakes the window thread so a cursor change is not stuck behind `SDL_WaitEvent`.

use std::sync::atomic::{AtomicU32, Ordering};

static EVENT: AtomicU32 = AtomicU32::new(0);

pub fn set_event(id: u32) {
    EVENT.store(id, Ordering::Release);
}

pub fn id() -> u32 {
    EVENT.load(Ordering::Acquire)
}

pub fn poke() {
    let id = id();
    if id == 0 {
        return;
    }
    // Safety: the event is zeroed, then only the user-event type is set. PushEvent
    // copies it onto SDL's queue and does not keep the pointer.
    unsafe {
        let mut event = sdl3_sys::events::SDL_Event::default();
        event.user.r#type = id;
        sdl3_sys::events::SDL_PushEvent(&mut event);
    }
}
