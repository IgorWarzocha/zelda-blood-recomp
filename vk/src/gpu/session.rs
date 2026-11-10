//! Compatibility boundary for the old scheduler's state-free packets.
//! Real game work goes through GameRenderer with guest resources and shaders.
use super::game::GameRenderer;
use crate::{Call, Error, Image};

pub(crate) struct Session {
    renderer: GameRenderer,
}

impl Session {
    pub(crate) fn open() -> Result<Self, Error> {
        Ok(Self {
            renderer: GameRenderer::open()?,
        })
    }
    pub(crate) fn name(&self) -> &str {
        self.renderer.device_name()
    }
    pub(crate) fn step(&self) -> &'static str {
        "guest resource replay required"
    }
    pub(crate) fn supports_view_2d(&self) -> bool {
        self.renderer.supports_view_2d()
    }

    pub(crate) fn allocate_guest(&mut self, _: &Image) -> Result<(), Error> {
        // This legacy image record has no format or extent. Inventing either
        // would create a different resource from the one the guest requested.
        Err(Error::Unsupported)
    }

    pub(crate) fn execute(&mut self, calls: &[Call], _: u64) -> Result<(), Error> {
        if calls.iter().any(|call| {
            !matches!(
                call,
                Call::Signal { .. } | Call::End { .. } | Call::Crumb(_) | Call::Marker(_)
            )
        }) {
            return Err(Error::Unsupported);
        }
        self.renderer.wait_idle()
    }

    pub(crate) fn frame(&mut self, _: u64) -> Result<(), Error> {
        // The old ticket does not identify a guest image to present.
        Err(Error::Unsupported)
    }
}
