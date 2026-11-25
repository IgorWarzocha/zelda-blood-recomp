//! Native view/pass products and scalar state qualify a retained primary.
//! Current Surface ownership and descriptor authority stay with each launch.
use super::*;
use crate::{
    TextureView,
    draw::{VertexDeclaration, WeakColorTargets},
    output::AttachmentStores,
    rate::RateIdentity,
    texture::RetainedView,
};
use native_vk::graphics::GraphicsHeapIdentity;
use std::sync::Weak;

pub(crate) struct GeneratedIdentity {
    pipeline: Weak<crate::pipeline::Installed>,
    shape: Shape,
    heap: Option<GraphicsHeapIdentity>,
    color_owner: WeakColorTargets,
    colors: Box<[Option<RetainedView>]>,
    depth: Option<RetainedView>,
    stencil: Option<RetainedView>,
    rate: Option<RateIdentity>,
    area: vk::Rect2D,
    viewport: [u32; 6],
    scissor: vk::Rect2D,
    raster_values: Option<crate::RasterValues>,
    vertex: Option<VertexDeclaration>,
    stores: AttachmentStores,
}

impl Launch {
    pub(crate) fn generated_identity(&self) -> Option<&Arc<GeneratedIdentity>> {
        self.native_state
            .get_or_init(|| {
                if let Some(plan) = self.plan.as_ref().and_then(plan::WeakPlan::upgrade) {
                    plan.generated_state(self)
                } else {
                    GeneratedIdentity::capture(self).map(Arc::new)
                }
            })
            .as_ref()
    }
}

impl GeneratedIdentity {
    pub(crate) fn indirect(&self) -> bool {
        self.shape.kind.indirect()
    }

    pub(crate) fn expired(&self) -> u8 {
        u8::from(self.pipeline.strong_count() == 0)
            | (u8::from(self.heap.as_ref().is_some_and(|heap| !heap.live())) << 1)
            | (u8::from(
                self.colors
                    .iter()
                    .flatten()
                    .chain(self.depth.iter())
                    .chain(self.stencil.iter())
                    .any(|view| !view.live()),
            ) << 2)
            | (u8::from(self.rate.as_ref().is_some_and(|rate| !rate.live())) << 3)
    }

    pub(crate) fn charges(&self, out: &mut Vec<(usize, u64)>) {
        out.extend(
            self.colors
                .iter()
                .flatten()
                .chain(self.depth.iter())
                .chain(self.stencil.iter())
                .map(|view| (view.identity(), view.retained_bytes())),
        );
        if let Some(rate) = &self.rate {
            rate.charges(out);
        }
        if let Some(vertex) = &self.vertex {
            out.push(vertex.charge());
        }
    }

    pub(in crate::execute) fn capture(launch: &Launch) -> Option<Self> {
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
            color_owner: draw.colors.downgrade(),
            colors: draw.colors.iter().map(retained_view).collect(),
            depth: retained_view(&draw.depth),
            stencil: retained_view(&draw.stencil),
            rate: draw.rate.as_ref().map(crate::RateBinding::identity),
            area: draw.area,
            viewport: viewport(&draw.viewport),
            scissor: draw.scissor,
            raster_values: draw.raster_values,
            vertex,
            stores: launch.attachment_stores(),
        })
    }

    pub(crate) fn matches_proof(self: &Arc<Self>, launch: &Launch) -> bool {
        launch
            .generated_identity()
            .is_some_and(|proof| Arc::ptr_eq(proof, self))
            || self.matches(launch)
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
            && self.raster_values == draw.raster_values
            && (self.color_owner.is_owner_of(&draw.colors)
                || (self.colors.len() == draw.colors.len()
                    && self
                        .colors
                        .iter()
                        .zip(draw.colors.iter())
                        .all(|(old, live)| same_view(old, live))))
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

fn retained_view(view: &Option<TextureView>) -> Option<RetainedView> {
    view.as_ref().map(TextureView::retained)
}

fn same_view(old: &Option<RetainedView>, live: &Option<TextureView>) -> bool {
    match (old, live) {
        (Some(old), Some(live)) => old.matches(live),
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
