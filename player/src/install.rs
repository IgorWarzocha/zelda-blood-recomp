//! Register the menu with the window thread. Does not open a window or a device.

use input::set_tick;

use crate::session::{self, with_session};

pub fn install() {
    let _ = session::session();
    set_tick(on_tick);
}

fn on_tick() {
    with_session(session::Session::tick);
}
