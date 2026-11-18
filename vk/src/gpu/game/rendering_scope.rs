//! Dynamic rendering belongs to the recording, not to individual draw calls.
use super::GameRenderer;
use ash::vk;
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone, PartialEq, Eq)]
struct Attachment {
    view: vk::ImageView,
    layout: vk::ImageLayout,
}

#[derive(PartialEq, Eq)]
pub(super) struct Scope {
    area: vk::Rect2D,
    colors: Vec<Attachment>,
    depth: Option<Attachment>,
    stencil: Option<Attachment>,
    rate: Option<(vk::ImageView, vk::Extent2D)>,
    samples: vk::SampleCountFlags,
    pub images: Vec<vk::Image>,
}

impl Scope {
    pub(super) fn new(
        area: vk::Rect2D,
        colors: &[vk::RenderingAttachmentInfo<'_>],
        depth: Option<&vk::RenderingAttachmentInfo<'_>>,
        stencil: Option<&vk::RenderingAttachmentInfo<'_>>,
        rate: Option<(vk::ImageView, vk::Extent2D)>,
        samples: vk::SampleCountFlags,
        images: Vec<vk::Image>,
    ) -> Option<Self> {
        // Resolves and non-STORE attachments have end-of-instance semantics.
        // Never defer those effects across a guest draw boundary.
        if colors.iter().chain(depth).chain(stencil).any(|a| {
            a.image_view != vk::ImageView::null()
                && (a.resolve_mode != vk::ResolveModeFlags::NONE
                    || a.store_op != vk::AttachmentStoreOp::STORE)
        }) {
            return None;
        }
        let attachment = |a: &vk::RenderingAttachmentInfo<'_>| Attachment {
            view: a.image_view,
            layout: a.image_layout,
        };
        Some(Self {
            area,
            colors: colors.iter().map(attachment).collect(),
            depth: depth.map(attachment),
            stencil: stencil.map(attachment),
            rate,
            samples,
            images,
        })
    }
}

impl GameRenderer {
    pub(super) fn end_rendering_scope(&mut self) {
        let Some(command) = self
            .submissions
            .recording
            .as_ref()
            .filter(|batch| batch.rendering.is_some())
            .map(|batch| batch.command)
        else {
            return;
        };
        self.end_rendering_counter(command);
        unsafe { self.logical.device.cmd_end_rendering(command) };
        let batch = self.submissions.recording.as_mut().unwrap();
        batch.rendering = None;
        batch.counter_corridor = false;
    }

    pub(super) fn prepare_rendering_scope(&mut self, scope: Option<&Scope>, loads: bool) {
        let compatible = loads
            && scope.is_some()
            && self
                .submissions
                .recording
                .as_ref()
                .is_some_and(|batch| batch.rendering.as_ref() == scope);
        if !compatible {
            self.end_rendering_scope();
        }
    }

    pub(super) fn begin_rendering_scope(
        &mut self,
        command: vk::CommandBuffer,
        rendering: &vk::RenderingInfo<'_>,
        scope: Option<Scope>,
    ) {
        static BEGUN: AtomicU64 = AtomicU64::new(0);
        static REUSED: AtomicU64 = AtomicU64::new(0);
        let batch = self.submissions.recording.as_mut().expect("draw recording");
        let reused = batch.rendering.is_some();
        if !reused {
            unsafe { self.logical.device.cmd_begin_rendering(command, rendering) };
            batch.rendering = scope;
        }
        let counter = if reused { &REUSED } else { &BEGUN };
        let count = counter.fetch_add(1, Ordering::Relaxed) + 1;
        if count.is_power_of_two() {
            eprintln!(
                "vk.rendering_scope {}={count}",
                if reused { "reused" } else { "begun" }
            );
        }
    }
}
