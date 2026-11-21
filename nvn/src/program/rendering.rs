//! Attachment order belongs to one rendering instance. End it only when a
//! changed target or a real dependency requires a command outside rendering.
use super::images::Images;
use crate::{Draw, TextureView, context::Context, execute::Launch};
use ash::vk;

#[derive(Clone, Copy)]
pub(super) enum Cut {
    Target,
    ImageDependency,
    BufferDependency,
    QueryOutput,
    Command,
    Finish,
}

#[derive(Default)]
pub(super) struct Rendering<'a> {
    current: Option<&'a Draw>,
    heap: Option<usize>,
    // Instances, continued draws, scoped acquires, removed attachment acquires,
    // rate conversions, and conversions reused within the same instance.
    pub(crate) work: [u64; 6],
    pub(crate) cuts: [u64; 6],
}

fn view(a: &Option<TextureView>, b: &Option<TextureView>) -> bool {
    a.as_ref().map(|v| v.0.handle) == b.as_ref().map(|v| v.0.handle)
}

impl<'a> Rendering<'a> {
    pub(super) fn active(&self) -> bool {
        self.current.is_some()
    }

    pub(super) fn continuation(&self, launch: &Launch, images: &Images) -> Result<(), Cut> {
        let (Some(prior), Some(next)) = (self.current, launch.draw()) else {
            return Err(Cut::Target);
        };
        let same_rate = match (&prior.rate, &next.rate) {
            (None, None) => true,
            (Some(a), Some(b)) => a.same_plan(b),
            _ => false,
        };
        if !same_rate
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
            return Err(Cut::Target);
        }
        // Descriptor writes and attachment feedback keep their outside-rendering
        // acquire. The rate source is a shader reader too. These proofs preserve
        // its converted pixels only while this rendering instance stays open.
        if launch
            .image_uses()
            .iter()
            .all(|use_| use_.attachment_only || !use_.writes() && images.reader_ready(use_))
        {
            Ok(())
        } else {
            Err(Cut::ImageDependency)
        }
    }

    pub(super) fn same_heap(&self, heap: Option<usize>) -> bool {
        heap.is_some() && self.heap == heap
    }

    pub(super) fn accept(&mut self, draw: &'a Draw, continued: bool, heap: Option<usize>) {
        self.heap = heap;
        self.current = Some(draw);
        self.work[usize::from(continued)] += 1;
        if draw.rate.is_some() {
            self.work[4 + usize::from(continued)] += 1;
        }
    }

    pub(super) fn end(&mut self, ctx: &Context, cmd: vk::CommandBuffer, cut: Cut) {
        // Every helper or outside-rendering cut invalidates native heap state.
        self.heap = None;
        if self.current.take().is_some() {
            self.cuts[cut as usize] += 1;
            unsafe { ctx.vk.cmd_end_rendering(cmd) };
        }
    }
}
