//! Merge all aliases of one launch before choosing its image dependencies.
use super::{Action, Pipeline, ShaderPacket};
use crate::Surface;
use ash::vk;
use std::{collections::HashMap, sync::Arc};
use vk::{AccessFlags2 as A, PipelineStageFlags2 as P};

pub(crate) struct ImageUse {
    pub(crate) surface: Surface,
    pub(crate) stages: P,
    pub(crate) access: A,
    pub(crate) shader_read: bool,
    pub(crate) attachment_only: bool,
    pub(crate) guest_write: bool,
}

impl ImageUse {
    pub(crate) fn writes(&self) -> bool {
        self.access.intersects(
            A::SHADER_STORAGE_WRITE | A::COLOR_ATTACHMENT_WRITE | A::DEPTH_STENCIL_ATTACHMENT_WRITE,
        )
    }
}

pub(super) fn collect(
    pipeline: &Pipeline,
    packet: &ShaderPacket,
    action: &Action,
) -> Arc<[ImageUse]> {
    let mut indices = HashMap::<vk::Image, usize>::new();
    let mut uses = Vec::<ImageUse>::new();
    let mut add =
        |surface: &Surface, stages: P, access: A, shader_read, attachment_only, guest_write| {
            if let Some(&index) = indices.get(&surface.0.handle) {
                let old = &mut uses[index];
                old.stages |= stages;
                old.access |= access;
                old.shader_read &= shader_read;
                old.attachment_only &= attachment_only;
                old.guest_write |= guest_write;
            } else {
                indices.insert(surface.0.handle, uses.len());
                uses.push(ImageUse {
                    surface: surface.clone(),
                    stages,
                    access,
                    shader_read,
                    attachment_only,
                    guest_write,
                });
            }
        };
    let shaders = if pipeline.0.point == vk::PipelineBindPoint::COMPUTE {
        P::COMPUTE_SHADER
    } else {
        P::ALL_GRAPHICS
    };
    for material in packet.materials.iter() {
        for surface in material.read_surfaces() {
            add(
                surface,
                shaders,
                A::SHADER_SAMPLED_READ | A::SHADER_STORAGE_READ,
                true,
                false,
                false,
            );
        }
        for surface in material.written_surfaces() {
            add(
                surface,
                shaders,
                A::SHADER_STORAGE_READ | A::SHADER_STORAGE_WRITE,
                false,
                false,
                true,
            );
        }
    }
    if let Action::Draw(draw) = action {
        if let Some(rate) = &draw.rate {
            add(
                rate.source().surface(),
                P::COMPUTE_SHADER,
                A::SHADER_SAMPLED_READ | A::SHADER_STORAGE_READ,
                true,
                false,
                false,
            );
        }
        pipeline
            .0
            .output
            .as_ref()
            .unwrap()
            .attachments(draw, |view, aspect, write| {
                let (stages, access) = if aspect == vk::ImageAspectFlags::COLOR {
                    (
                        P::COLOR_ATTACHMENT_OUTPUT,
                        A::COLOR_ATTACHMENT_READ | A::COLOR_ATTACHMENT_WRITE,
                    )
                } else {
                    (
                        P::EARLY_FRAGMENT_TESTS | P::LATE_FRAGMENT_TESTS,
                        A::DEPTH_STENCIL_ATTACHMENT_READ | A::DEPTH_STENCIL_ATTACHMENT_WRITE,
                    )
                };
                // LOAD/STORE are physical accesses even when the guest pipeline
                // masks every fragment write. Guest ownership keeps its own flag.
                add(view.surface(), stages, access, false, true, write);
            });
    }
    uses.into()
}
