//! SDL game window and its thread.
//!
//! Video calls run on the thread that initialised video. The swapchain stays
//! with the presenter. Keyboard and mouse events go to [`crate::keyboard`] first.

mod api;
mod close;
mod dispatch;
mod frame;
mod hooks;
mod loading;
mod log;
mod open;
pub(crate) mod pad;
mod pad_choose;
mod pad_devices;
pub(crate) mod pad_read;
pub(crate) mod pad_scan;
mod probe;
mod slot;
mod steam_pads;
mod surface;
mod switch_rumble;
mod thread;
mod types;
mod virtual_pad;

pub use api::GameWindow;
pub use hooks::{Presenter, set_tick};
pub use types::{ClientSize, Focus, GraphicsPtr, PixelDensity, ProbeClick, WindowEvent};

impl GameWindow {
    pub fn handle(&self, event: &WindowEvent) {
        dispatch::handle_window(event);
    }

    pub fn probe_focus(&self, focus: Focus) {
        probe::focus(focus);
    }

    pub fn probe_escape(&self) {
        probe::escape();
    }

    pub fn probe_click(&self, where_: ProbeClick) -> bool {
        probe::click(where_)
    }
}
