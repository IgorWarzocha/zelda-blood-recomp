//! The sealed outgoing patch is a small program of explicit field writes.
use super::super::{BootFault, Context};
use crate::graphics::guest_commands::{bindings::OutputBindings, graphics::Graphics};
use std::{collections::BTreeMap, sync::Arc};

pub(super) struct Outgoing {
    local: Context,
    graphics: Box<[Field]>,
    bindings: OutputBindings,
}

macro_rules! fields {
    ($consumer:ident) => {
        $consumer!(
            viewport,
            scissor,
            depth_range,
            depth_bounds,
            rate_image,
            rate_viewport,
            render_enable,
            condition,
            raster_discard,
            depth_clamp,
            restart,
            geometry_mode,
            color,
            channel_mask,
            polygon,
            depth,
            alpha_to_coverage,
            blend_color,
            sample_mask,
            alpha_ref,
            line_width,
            point_size,
            patch_size,
            depth_bias,
            attributes,
            streams
        );
    };
}

macro_rules! declare {
    ($($field:ident),*) => {
        #[allow(non_camel_case_types)]
        enum Field {
            $($field,)*
            Targets,
            Blend(usize),
            Palette(usize),
            Vertex(usize),
            Stencil(usize, usize),
        }
    };
}
fields!(declare);

impl Outgoing {
    pub(super) fn new(local: &Context) -> Self {
        let mut graphics = Vec::new();
        macro_rules! collect {
            ($($field:ident),*) => {$(
                if local.graphics.$field.is_some() { graphics.push(Field::$field); }
            )*};
        }
        fields!(collect);
        if local.graphics.targets.is_some() {
            graphics.push(Field::Targets);
        }
        graphics.extend(
            local
                .graphics
                .blend
                .iter()
                .enumerate()
                .filter(|(_, value)| value.is_some())
                .map(|(index, _)| Field::Blend(index)),
        );
        graphics.extend(
            local
                .graphics
                .palettes
                .iter()
                .enumerate()
                .filter(|(_, value)| value.is_some())
                .map(|(index, _)| Field::Palette(index)),
        );
        graphics.extend(
            local
                .graphics
                .vertices
                .iter()
                .enumerate()
                .filter(|(_, value)| value.is_some())
                .map(|(index, _)| Field::Vertex(index)),
        );
        for (face, values) in local.graphics.stencil.iter().enumerate() {
            graphics.extend(
                values
                    .iter()
                    .enumerate()
                    .filter(|(_, value)| value.is_some())
                    .map(|(index, _)| Field::Stencil(face, index)),
            );
        }
        Self {
            bindings: OutputBindings::new(local.registers.clone()),
            local: local.clone(),
            graphics: graphics.into_boxed_slice(),
        }
    }

    pub(super) fn apply(
        &self,
        incoming: &Context,
        values: &BTreeMap<u64, u64>,
    ) -> Result<Context, BootFault> {
        let mut graphics = incoming.graphics.clone();
        for field in &self.graphics {
            field.apply(&self.local.graphics, &mut graphics);
        }
        let registers = self.bindings.apply(&incoming.registers, values)?;
        let mut strides = incoming.strides;
        strides.merge(self.local.strides);
        Ok(Context {
            graphics,
            registers,
            strides,
        })
    }
}

impl Field {
    fn apply(&self, local: &Graphics, out: &mut Arc<Graphics>) {
        macro_rules! apply {
            ($($field:ident),*) => {
                match *self {
                    $(Field::$field => {
                        if out.$field != local.$field {
                            Arc::make_mut(out).$field = local.$field.clone();
                        }
                    },)*
                    Field::Targets => {
                        if out.targets.as_ref().map(Arc::as_ptr)
                            != local.targets.as_ref().map(Arc::as_ptr)
                        {
                            Arc::make_mut(out).targets = local.targets.clone();
                        }
                    }
                    Field::Blend(index) => {
                        if out.blend[index] != local.blend[index] {
                            Arc::make_mut(out).blend[index] = local.blend[index];
                        }
                    }
                    Field::Palette(index) => {
                        if out.palettes[index] != local.palettes[index] {
                            Arc::make_mut(out).palettes[index] = local.palettes[index];
                        }
                    }
                    Field::Vertex(index) => {
                        if out.vertices[index] != local.vertices[index] {
                            Arc::make_mut(out).vertices[index] = local.vertices[index];
                        }
                    }
                    Field::Stencil(face, index) => {
                        if out.stencil[face][index] != local.stencil[face][index] {
                            Arc::make_mut(out).stencil[face][index] = local.stencil[face][index];
                        }
                    }
                }
            };
        }
        fields!(apply);
    }
}
