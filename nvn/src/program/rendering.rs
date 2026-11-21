//! Attachment order belongs to one rendering instance. End it only when a
//! changed target or a real dependency requires a command outside rendering.
use super::images::Images;
use crate::{Draw, TextureView, context::Context, execute::Launch};
use ash::vk;

#[derive(Default)]
pub(super) struct Rendering<'a> {
    current: Option<&'a Draw>,
    // Instances, continued draws, scoped acquires, attachment acquires removed.
    pub(crate) work: [u64; 4],
}

fn view(a: &Option<TextureView>, b: &Option<TextureView>) -> bool {
    a.as_ref().map(|v| v.0.handle) == b.as_ref().map(|v| v.0.handle)
}

impl<'a> Rendering<'a> {
    pub(super) fn continues(&self, launch: &Launch, images: &Images) -> bool {
        let (Some(prior), Some(next)) = (self.current, launch.draw()) else {
            return false;
        };
        if prior.rate.is_some()
            || next.rate.is_some()
            || prior.area != next.area
            || prior.colors.len() != next.colors.len()
            || !prior
                .colors
                .iter()
                .zip(next.colors.iter())
                .all(|(a, b)| view(a, b))
            || !view(&prior.depth, &next.depth)
            || !view(&prior.stencil, &next.stencil)
        {
            return false;
        }
        // Descriptor writes and attachment feedback keep their outside-rendering
        // acquire. Fresh shader readers already have the producer publication.
        launch
            .image_uses()
            .iter()
            .all(|use_| use_.attachment_only || !use_.writes() && images.reader_ready(use_))
    }

    pub(super) fn accept(&mut self, draw: &'a Draw, continued: bool) {
        self.current = Some(draw);
        self.work[usize::from(continued)] += 1;
    }

    pub(super) fn end(&mut self, ctx: &Context, cmd: vk::CommandBuffer) {
        if self.current.take().is_some() {
            unsafe { ctx.vk.cmd_end_rendering(cmd) };
        }
    }
}
