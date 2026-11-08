//! Public window values. This module does not own the swapchain.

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

/// Address of a graphics-owned Vulkan object. Zero is null.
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
    Client,
    ActivateClient,
    /// SDL has no title-bar activation event.
    ActivateTitleBar,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WindowEvent {
    Input(crate::keyboard::HostEvent),
    PixelSizeChanged,
    Resized,
    Restored,
    DisplayChanged,
    Quit,
    CloseRequested,
}
