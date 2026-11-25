use super::{Action, Launch};
use crate::{DescriptorValue, Draw, DrawArgs, WeakSurface};
use std::fmt::{self, Write};

impl Launch {
    pub(crate) fn bound_sampled_surface(&self, surface: &WeakSurface) -> bool {
        self.packet.materials.iter().flatten().any(|m| {
            m.import_surfaces()
                .any(|group| group.iter().any(|s| surface.matches(s)))
                && m.diagnostic_descriptors().any(|d| {
                    if d.write {
                        return false;
                    }
                    let view = match &d.value {
                        DescriptorValue::OrderedSampled(v)
                        | DescriptorValue::Texture(v)
                        | DescriptorValue::Combined(v, _) => v,
                        _ => return false,
                    };
                    let info = view.info();
                    info.usage.contains(vk::ImageUsageFlags::SAMPLED)
                        && info.aspects == vk::ImageAspectFlags::COLOR
                        && info.levels == (0..1)
                        && info.layers == (0..1)
                        && surface.matches(view.surface())
                })
        })
    }

    pub(crate) fn window_draw(&self) -> Option<&Draw> {
        match &self.action {
            Action::Draw(draw) => Some(draw),
            _ => None,
        }
    }

    pub(crate) fn window_color_write(&self, slot: usize) -> bool {
        self.window_draw().is_some_and(|draw| {
            self.pipeline
                .0
                .output
                .as_ref()
                .unwrap()
                .color_writes(draw, slot)
        })
    }

    pub(crate) fn window_trace(
        &self,
        slot: usize,
        canvas: &WeakSurface,
        canvas_writer: Option<(u64, usize, usize)>,
    ) -> String {
        let draw = self.window_draw().unwrap();
        let target = draw.colors[slot].as_ref().unwrap().info();
        let mut detail = String::new();
        if let Some(diagnostics) = &draw.diagnostics {
            let [first, fragment] = &diagnostics.sources;
            write!(
                detail,
                " vertex_or_mesh={} fs={}",
                Hex(first),
                Hex(fragment)
            )
            .unwrap();
        }
        write!(
            detail,
            " slot={slot} target_format={:?} target_mips={:?} target_layers={:?} args={} area={:?} viewport={:?} scissor={:?}",
            target.format, target.levels, target.layers, Arguments(&draw.args),
            draw.area, draw.viewport, draw.scissor,
        ).unwrap();
        if let Some(trace) = self
            .pipeline
            .0
            .output
            .as_ref()
            .and_then(|o| o.trace.as_deref())
        {
            write!(
                detail,
                " topology={:?} raster_discard={} cull={:?} depth_test={} sample_mask={:#x} blend={:?} logic_op={:?} blend_constants={:?}",
                trace.topology, trace.discard, trace.cull, trace.depth_test, trace.sample_mask,
                trace.colors.get(slot).map(|c| c.blend), trace.logic_op,
                draw.raster_values.as_ref().filter(|_| self.pipeline.0.raster_values.is_some()).map_or(trace.blend_constants, crate::RasterValues::blend_constants),
            ).unwrap();
        }
        let mut bindings = 0;
        let mut preview = 0;
        for material in self.packet.materials.iter().flatten() {
            let mentions_canvas = material
                .import_surfaces()
                .any(|group| group.iter().any(|s| canvas.matches(s)));
            for (index, descriptor) in material.diagnostic_descriptors().enumerate() {
                if !mentions_canvas && (preview == 4 || index == 16) {
                    break;
                }
                let view = match &descriptor.value {
                    DescriptorValue::OrderedSampled(view)
                    | DescriptorValue::Texture(view)
                    | DescriptorValue::Combined(view, _)
                        if !descriptor.write =>
                    {
                        view
                    }
                    _ => continue,
                };
                let info = view.info();
                if !info.usage.contains(vk::ImageUsageFlags::SAMPLED) {
                    continue;
                }
                if preview < 4 {
                    preview += 1;
                    write!(
                        detail,
                        " sampled_preview={}:{}@{:#x}",
                        descriptor.binding,
                        descriptor.element,
                        view.surface().identity(),
                    )
                    .unwrap();
                }
                if mentions_canvas && canvas.matches(view.surface()) {
                    bindings += 1;
                    if bindings <= 4 {
                        write!(
                            detail,
                            " canvas_bound={}:{} format={:?} mips={:?} layers={:?} swizzle={:?}",
                            descriptor.binding,
                            descriptor.element,
                            info.format,
                            info.levels,
                            info.layers,
                            info.swizzle,
                        )
                        .unwrap();
                    }
                }
            }
        }
        if bindings != 0 {
            write!(detail, " canvas_bindings={bindings} canvas_writer=").unwrap();
            match canvas_writer {
                Some((value, usize::MAX, usize::MAX)) => write!(detail, "{value}:neural").unwrap(),
                Some((value, program, op)) => write!(detail, "{value}:{program}:{op}").unwrap(),
                None => detail.push_str("unknown"),
            }
        } else {
            detail.push_str(" canvas_bindings=0");
        }
        detail
    }
}

use ash::vk;

struct Hex<'a>(&'a [u8; 32]);
impl fmt::Display for Hex<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for value in self.0 {
            write!(f, "{value:02x}")?;
        }
        Ok(())
    }
}

struct Arguments<'a>(&'a DrawArgs);
impl fmt::Display for Arguments<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            DrawArgs::Direct(vk::DrawIndirectCommand {
                vertex_count: count,
                instance_count: instances,
                first_vertex: first,
                first_instance,
            }) => {
                write!(f, "direct:{count}:{instances}:{first}:{first_instance}")
            }
            DrawArgs::Indexed(vk::DrawIndexedIndirectCommand {
                index_count: count,
                instance_count: instances,
                first_index: first,
                vertex_offset,
                first_instance,
            }) => {
                write!(
                    f,
                    "indexed:{count}:{instances}:{first}:{vertex_offset}:{first_instance}"
                )
            }
            DrawArgs::Indirect {
                indexed,
                count,
                stride,
                ..
            } => {
                write!(
                    f,
                    "indirect:indexed={indexed}:count={count}:stride={stride}"
                )
            }
            DrawArgs::Mesh { groups } => write!(f, "mesh:{groups:?}"),
            DrawArgs::MeshIndirect { .. } => f.write_str("mesh_indirect"),
        }
    }
}
