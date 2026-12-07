//! Resolve each launch's operands from its original local and caller state.
use super::super::{Context, texture_copy};
use crate::graphics::{
    guest_commands::{
        bindings::BindingProjection,
        graphics::{Graphics, GraphicsRead, RenderMode, Stream, Targets, shading_rate::RateImage},
    },
    guest_memory::DescriptorPool,
    guest_shaders::Range,
};
use std::{collections::BTreeMap, sync::Arc};

pub(in crate::graphics::guest_commands) struct LaunchOperands<'a> {
    local: &'a LocalOwners,
    incoming: &'a Context,
    values: &'a BTreeMap<u64, u64>,
    graphics: GraphicsProjection<'a>,
}

impl<'a> LaunchOperands<'a> {
    pub(super) fn new(
        local: &'a Arc<LocalOwners>,
        incoming: &'a Context,
        values: &'a BTreeMap<u64, u64>,
    ) -> Self {
        Self {
            local,
            incoming,
            values,
            graphics: GraphicsProjection {
                local,
                incoming: &incoming.graphics,
            },
        }
    }

    pub(in crate::graphics::guest_commands) fn graphics(&self) -> &dyn GraphicsRead {
        &self.graphics
    }

    pub(in crate::graphics::guest_commands) fn owned_graphics(&self) -> OwnedGraphicsProjection {
        self.graphics.owned()
    }

    pub(in crate::graphics::guest_commands) fn bindings(
        &self,
        stage: usize,
    ) -> BindingProjection<'a> {
        BindingProjection::new(self.local, &self.incoming.registers, self.values, stage)
    }

    pub(in crate::graphics::guest_commands) fn source(
        &self,
        stage: usize,
    ) -> Option<&'a Arc<shader::native::Source>> {
        self.bindings(stage).source()
    }

    pub(in crate::graphics::guest_commands) fn strides(&self) -> texture_copy::Strides {
        let mut strides = self.incoming.strides;
        strides.merge(self.local.strides());
        strides
    }

    #[inline]
    pub(in crate::graphics::guest_commands) fn textures(&self) -> Option<&'a DescriptorPool> {
        if self.local.pool_writes & 1 != 0
            && let Some(pool) = self
                .local
                .layers()
                .find_map(|layer| layer.registers.patch.texture_pool.as_ref())
        {
            return Some(pool);
        }
        self.incoming.registers.patch.texture_pool.as_ref()
    }

    #[inline]
    pub(in crate::graphics::guest_commands) fn samplers(&self) -> Option<&'a DescriptorPool> {
        if self.local.pool_writes & 2 != 0
            && let Some(pool) = self
                .local
                .layers()
                .find_map(|layer| layer.registers.patch.sampler_pool.as_ref())
        {
            return Some(pool);
        }
        self.incoming.registers.patch.sampler_pool.as_ref()
    }
}

/// A nested occurrence lends original sparse state owners, not merged values.
pub(in crate::graphics::guest_commands) struct LocalOwners {
    layer: Context,
    parent: Option<Arc<LocalOwners>>,
    strides: texture_copy::Strides,
    stage_writes: u8,
    pool_writes: u8,
}

pub(in crate::graphics::guest_commands) struct LayersIter<'a> {
    next: Option<&'a LocalOwners>,
}

impl<'a> Iterator for LayersIter<'a> {
    type Item = &'a Context;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        let cur = self.next?;
        self.next = cur.parent.as_deref();
        Some(&cur.layer)
    }
}

impl LocalOwners {
    pub(super) fn append(base: Option<&Arc<Self>>, prefix: &Context) -> Self {
        let mut strides = base.map_or_else(Default::default, |base| base.strides);
        strides.merge(prefix.strides);
        let stage_writes =
            base.map_or(0, |base| base.stage_writes) | prefix.registers.patch.stage_writes_mask();
        let pool_writes = base.map_or(0, |base| base.pool_writes)
            | u8::from(prefix.registers.patch.texture_pool.is_some())
            | (u8::from(prefix.registers.patch.sampler_pool.is_some()) << 1);
        Self {
            layer: prefix.clone(),
            parent: base.cloned(),
            strides,
            stage_writes,
            pool_writes,
        }
    }

    #[inline]
    pub(in crate::graphics::guest_commands) fn stage_writes(&self) -> u8 {
        self.stage_writes
    }

    #[inline]
    pub(in crate::graphics::guest_commands) fn layers(&self) -> LayersIter<'_> {
        LayersIter { next: Some(self) }
    }

    fn strides(&self) -> texture_copy::Strides {
        self.strides
    }

    pub(super) fn full_patch(&self) -> Context {
        let mut stack: smallvec::SmallVec<[&Context; 4]> = smallvec::SmallVec::new();
        for layer in self.layers() {
            stack.push(layer);
        }
        let mut iter = stack.into_iter().rev();
        let mut merged = iter.next().cloned().unwrap_or_default();
        for layer in iter {
            merged = merged.apply(layer);
        }
        merged
    }
}

/// Read original graphics owners without merging a Context.
#[derive(Clone, Copy)]
struct GraphicsProjection<'a> {
    local: &'a Arc<LocalOwners>,
    incoming: &'a Arc<Graphics>,
}

#[derive(Clone)]
pub(in crate::graphics::guest_commands) struct OwnedGraphicsProjection {
    local: Arc<LocalOwners>,
    incoming: Arc<Graphics>,
}

impl GraphicsProjection<'_> {
    fn owned(&self) -> OwnedGraphicsProjection {
        OwnedGraphicsProjection {
            local: self.local.clone(),
            incoming: self.incoming.clone(),
        }
    }

    fn layers(&self) -> impl Iterator<Item = &Graphics> {
        self.local
            .layers()
            .map(|layer| layer.graphics.as_ref())
            .chain(std::iter::once(self.incoming.as_ref()))
    }
}

impl OwnedGraphicsProjection {
    fn layers(&self) -> impl Iterator<Item = &Graphics> {
        self.local
            .layers()
            .map(|layer| layer.graphics.as_ref())
            .chain(std::iter::once(self.incoming.as_ref()))
    }
}

macro_rules! scalar_fields {
    ($($name:ident: $value:ty),* $(,)?) => {$(
        fn $name(&self) -> Option<$value> {
            self.layers().find_map(|layer| layer.$name)
        }
    )*};
}

macro_rules! graphics_read {
    ($owner:ty) => {
        impl GraphicsRead for $owner {
            scalar_fields!(
                viewport: [f32; 4],
                scissor: [i32; 4],
                depth_range: [f32; 2],
                depth_bounds: Option<[u32; 2]>,
                rate_viewport: bool,
                render_mode: RenderMode,
                raster_discard: bool,
                depth_clamp: bool,
                restart: Option<u32>,
                geometry_mode: u32,
                color: u32,
                channel_mask: u32,
                polygon: u32,
                depth: u64,
                alpha_to_coverage: bool,
                blend_color: [f32; 4],
                sample_mask: u32,
                alpha_ref: f32,
                line_width: f32,
                depth_bias: [f32; 3],
                attributes: [u32; 16],
                streams: [Stream; 16],
            );
            fn targets(&self) -> Option<&Arc<Targets>> {
                self.layers().find_map(|layer| layer.targets.as_ref())
            }
            fn rate_image(&self) -> Option<&Option<RateImage>> {
                self.layers().find_map(|layer| layer.rate_image.as_ref())
            }
            fn palette(&self, index: usize) -> Option<u64> {
                self.layers().find_map(|layer| layer.palettes[index])
            }
            fn blend(&self, index: usize) -> Option<u64> {
                self.layers().find_map(|layer| layer.blend[index])
            }
            fn vertex(&self, index: usize) -> Option<Range> {
                self.layers().find_map(|layer| layer.vertices[index])
            }
            fn stencil(&self, face: usize) -> [Option<u32>; 3] {
                std::array::from_fn(|index| self.layers().find_map(|layer| layer.stencil[face][index]))
            }
        }
    };
}

graphics_read!(GraphicsProjection<'_>);
graphics_read!(OwnedGraphicsProjection);
