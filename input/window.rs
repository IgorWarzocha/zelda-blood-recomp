//! SDL game window and its thread.
//!
//! Video calls run on the thread that initialised video. Other threads hand work to it.
//! The swapchain, present, and vsync stay with the graphics presenter. This module tells
//! that presenter when the drawable size, focus, refresh rate, or close request changes.
//! Keyboard and mouse events go to [`super::keyboard`] first; the menu is a later neighbor.
#![allow(dead_code, unused_variables)]

use super::keyboard::HostEvent;

/// Drawable size in pixels.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ClientSize {
    pub width: i32,
    pub height: i32,
}

/// Pixels per window unit. Host mouse positions are in window units.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PixelDensity(pub f64);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Focus {
    In,
    Out,
}

/// Address of a graphics-owned Vulkan object. Zero is null. This module does not dereference it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GraphicsPtr(pub usize);

impl GraphicsPtr {
    pub const NULL: Self = Self(0);

    pub const fn is_null(self) -> bool {
        self.0 == 0
    }
}

/// Left click delivered to the window thread by a probe.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProbeClick {
    /// Client area.
    Client,
    /// Activation from the client area.
    ActivateClient,
    /// Activation from the title bar. SDL has no such event.
    ActivateTitleBar,
}

/// What the window thread handles besides posted settings and close requests.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WindowEvent {
    Input(HostEvent),
    PixelSizeChanged,
    Resized,
    Restored,
    DisplayChanged,
    Quit,
    CloseRequested,
}

/// The game window. Not a swapchain.
pub struct GameWindow {
    _thread: (),
}

impl GameWindow {
    /// Starts video if needed and opens the window once. `false` is not represented:
    /// failure stays inside the stub until the presenter can receive it.
    pub fn open() -> Self {
        super::pending("window")
    }

    /// Any thread.
    pub fn density(&self) -> PixelDensity {
        super::pending("window")
    }

    /// 96 at 100% scale, including before the window exists.
    pub fn dpi(&self) -> u32 {
        super::pending("window")
    }

    pub fn client_size(&self) -> ClientSize {
        super::pending("window")
    }

    /// Nothing to present into: minimized or hidden.
    pub fn minimized(&self) -> bool {
        super::pending("window")
    }

    /// Drawable area becomes this pixel size. Runs on the window thread.
    pub fn resize(&self, size: ClientSize) {
        super::pending("window")
    }

    /// Current display mode in pixels, or `None` before a window exists.
    pub fn monitor_size(&self) -> Option<ClientSize> {
        super::pending("window")
    }

    /// Refresh rate of the window's monitor. `None` when unknown.
    pub fn monitor_refresh_hz(&self) -> Option<f64> {
        super::pending("window")
    }

    /// Instance extension names from the loader the window thread opened.
    pub fn instance_extensions(&self) -> &'static [&'static str] {
        super::pending("window")
    }

    pub fn queue_family_can_present(
        &self,
        instance: GraphicsPtr,
        device: GraphicsPtr,
        queue_family: u32,
    ) -> bool {
        super::pending("window")
    }

    /// New Vulkan surface for `instance`. Window thread. Graphics owns both objects.
    pub fn surface(&self, instance: GraphicsPtr) -> GraphicsPtr {
        super::pending("window")
    }

    /// `TOTK_WINDOW_SIZE` and `TOTK_FULLSCREEN` changed. Posted to the window thread.
    pub fn apply_settings(&self) {
        super::pending("window")
    }

    pub fn request_close(&self) {
        super::pending("window")
    }

    pub fn handle(&self, event: &WindowEvent) {
        super::pending("window")
    }

    /// Synthetic focus, handled on the window thread before return.
    pub fn probe_focus(&self, focus: Focus) {
        super::pending("window")
    }

    pub fn probe_escape(&self) {
        super::pending("window")
    }

    /// `false` when this window system has no such event.
    pub fn probe_click(&self, where_: ProbeClick) -> bool {
        super::pending("window")
    }
}
