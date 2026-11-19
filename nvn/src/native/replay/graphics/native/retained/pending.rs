//! Retain an actual draw before its first cold stage has finished compiling.
use super::*;
use crate::native::DeviceSession;

impl Executor {
    pub(in crate::native::replay::graphics) fn retain_pending_graphics_recipe(
        &mut self,
        runtime: &DeviceSession,
        state: &Snapshot,
        draw: &Draw,
        formats: &[v::Format],
        requests: Vec<[u8; 32]>,
        mesh: bool,
    ) -> Result<(), Error> {
        let targets = state.targets.as_ref().ok_or(Error::Argument)?;
        let mut depth = v::Format::UNDEFINED;
        let mut stencil = v::Format::UNDEFINED;
        if let Some(target) = targets.depth {
            let (format, aspect) = self.native_attachment_format(runtime, target)?;
            if aspect == v::ImageAspectFlags::COLOR {
                return Err(Error::Argument);
            }
            if aspect.contains(v::ImageAspectFlags::DEPTH) {
                depth = format;
            }
            if aspect.contains(v::ImageAspectFlags::STENCIL) {
                stencil = format;
            }
        }
        let samples = self.native_graphics_samples(runtime, targets)?;
        // Vertex shader inputs and the final VPRS selector are compiler facts.
        // Save their address-free source state, then derive the same declarations
        // from checked current products at startup. Empty fields are never used
        // as a provisional pipeline or a readiness claim.
        self.persist_graphics_recipe(&Record {
            interface_pending: true,
            requests,
            state: state.clone(),
            primitive: draw.primitive,
            mesh,
            samples,
            negative: self.depth_minus_w,
            formats: formats.to_vec(),
            depth,
            stencil,
            bindings: Vec::new(),
            attributes: Vec::new(),
            shading: Default::default(),
        })
    }
}
