//! Window-system surface for presentation on the discrete device.

use ash::vk;
use raw_window_handle::{RawDisplayHandle, RawWindowHandle};

use super::instance::Loaded;
use crate::error::Error;

pub(super) fn from_window(
    loaded: &Loaded,
    display: RawDisplayHandle,
    window: RawWindowHandle,
) -> Result<vk::SurfaceKHR, Error> {
    unsafe { ash_window::create_surface(loaded.entry(), loaded.instance(), display, window, None) }
        .map_err(|result| {
            eprintln!("vk window surface: {result:?}");
            Error::Surface
        })
}
