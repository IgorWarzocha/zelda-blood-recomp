//! Weak object incarnations and scalar command state qualify a retained primary
//! template without keeping a Context or mutable draw resources in its cache key.
use super::*;
use crate::{
    TextureView, draw::VertexDeclaration, output::AttachmentStores, rate::RateIdentity,
    texture::View,
};
use native_vk::graphics::GraphicsHeapIdentity;
use std::sync::Weak;

pub(crate) struct GeneratedIdentity {
    pipeline: Weak<crate::pipeline::Installed>,
    shape: Shape,
    heap: Option<GraphicsHeapIdentity>,
    colors: Box<[Option<Weak<View>>]>,
    depth: Option<Weak<View>>,
    stencil: Option<Weak<View>>,
    rate: Option<RateIdentity>,
    area: vk::Rect2D,
    viewport: [u32; 6],
    scissor: vk::Rect2D,
    vertex: Option<VertexDeclaration>,
    stores: AttachmentStores,
}

impl Launch {
    pub(crate) fn generated_identity(&self) -> Option<GeneratedIdentity> {
        GeneratedIdentity::capture(self)
    }
}

impl GeneratedIdentity {
    pub(crate) fn live(&self) -> bool {
        self.pipeline.strong_count() != 0
            && self.heap.as_ref().is_none_or(GraphicsHeapIdentity::live)
            && self
                .colors
                .iter()
                .flatten()
                .chain(self.depth.iter())
                .chain(self.stencil.iter())
                .all(|view| view.strong_count() != 0)
            && self.rate.as_ref().is_none_or(RateIdentity::live)
    }

    fn capture(launch: &Launch) -> Option<Self> {
        let shape = launch.generated_shape()?.clone();
        let draw = launch.draw()?;
        let vertex = if launch.pipeline.0.dynamic_vertex_input {
            Some(draw.vertex_input.as_ref()?.declaration())
        } else {
            None
        };
        Some(Self {
            pipeline: Arc::downgrade(&launch.pipeline.0),
            shape,
            heap: launch.generated_heap()?.resident_identity(),
            colors: draw.colors.iter().map(weak_view).collect(),
            depth: weak_view(&draw.depth),
            stencil: weak_view(&draw.stencil),
            rate: draw.rate.as_ref().map(crate::RateBinding::identity),
            area: draw.area,
            viewport: viewport(&draw.viewport),
            scissor: draw.scissor,
            vertex,
            stores: launch.attachment_stores(),
        })
    }

    pub(crate) fn matches(&self, launch: &Launch) -> bool {
        if self.pipeline.as_ptr() != Arc::as_ptr(&launch.pipeline.0)
            || launch.generated_shape() != Some(&self.shape)
            || self.stores != launch.attachment_stores()
        {
            return false;
        }
        let Some(draw) = launch.draw() else {
            return false;
        };
        let Some(heap) = launch.generated_heap() else {
            return false;
        };
        self.heap
            .as_ref()
            .map_or_else(|| heap.descriptor_free(), |identity| identity.matches(heap))
            && self.area == draw.area
            && self.viewport == viewport(&draw.viewport)
            && self.scissor == draw.scissor
            && self.colors.len() == draw.colors.len()
            && self
                .colors
                .iter()
                .zip(draw.colors.iter())
                .all(|(old, live)| same_view(old, live))
            && same_view(&self.depth, &draw.depth)
            && same_view(&self.stencil, &draw.stencil)
            && match (&self.rate, &draw.rate) {
                (Some(old), Some(live)) => old.matches(live),
                (None, None) => true,
                _ => false,
            }
            && match (&self.vertex, &draw.vertex_input) {
                (Some(old), Some(live)) => old.matches(live),
                (None, _) => !launch.pipeline.0.dynamic_vertex_input,
                _ => false,
            }
    }
}

fn weak_view(view: &Option<TextureView>) -> Option<Weak<View>> {
    view.as_ref().map(|view| Arc::downgrade(&view.0))
}

fn same_view(old: &Option<Weak<View>>, live: &Option<TextureView>) -> bool {
    match (old, live) {
        (Some(old), Some(live)) => old.as_ptr() == Arc::as_ptr(&live.0),
        (None, None) => true,
        _ => false,
    }
}

fn viewport(viewport: &vk::Viewport) -> [u32; 6] {
    [
        viewport.x,
        viewport.y,
        viewport.width,
        viewport.height,
        viewport.min_depth,
        viewport.max_depth,
    ]
    .map(f32::to_bits)
}
