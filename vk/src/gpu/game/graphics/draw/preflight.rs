mod attachments;
mod bindings;
mod diagnostics;
mod state;

use super::super::descriptors::{ResolvedDescriptors, Uses};
use super::*;
use std::fmt;

/// Empty on the hot path; strings and diagnostic I/O exist only on failure.
#[derive(Default)]
pub(in super::super) struct Validation {
    reasons: Vec<(Error, String)>,
    pub index_range: Option<(u64, u64)>,
    pub max_vertex: Option<u64>,
    pub descriptor_allocation: Option<(vk::DescriptorPool, vk::DescriptorSet)>,
}
impl Validation {
    pub fn require(&mut self, valid: bool, error: Error, reason: fmt::Arguments<'_>) {
        if !valid {
            self.reasons.push((error, reason.to_string()));
        }
    }
    pub fn result(&self) -> Result<(), Error> {
        self.reasons
            .first()
            .map_or(Ok(()), |(error, _)| Err(*error))
    }
}

pub(super) struct ResolvedDraw {
    pub colors: Vec<vk::RenderingAttachmentInfo<'static>>,
    pub depth: Option<vk::RenderingAttachmentInfo<'static>>,
    pub stencil: Option<vk::RenderingAttachmentInfo<'static>>,
    pub written: Vec<(u64, u32, u32, vk::ImageAspectFlags)>,
    pub descriptors: ResolvedDescriptors,
    pub descriptor_recipe: Option<std::sync::Arc<super::super::descriptors::recipe::Prepared>>,
    pub uses: Uses,
    pub set_layout: vk::DescriptorSetLayout,
    pub feedback: Vec<u64>,
    pub validation: Validation,
}

impl GameRenderer {
    pub(super) fn preflight_draw(
        &self,
        packet: &DrawPacket<'_>,
        mesh: Option<MeshDispatch>,
        images: Option<&super::super::ImageBindings>,
    ) -> Result<ResolvedDraw, Error> {
        let mut validation = Validation::default();
        let pipeline = self.graphics.pipelines.get(&packet.pipeline);
        validation.require(
            pipeline.is_some(),
            Error::Missing,
            format_args!("pipeline missing"),
        );
        if let Some(pipeline) = pipeline {
            validation.require(
                pipeline.mesh == mesh.is_some(),
                Error::Phase,
                format_args!("pipeline mesh_mode"),
            );
            validation.require(
                packet.colors.len() == pipeline.colors.len(),
                Error::Pipeline,
                format_args!(
                    "color_count packet={} pipeline={}",
                    packet.colors.len(),
                    pipeline.colors.len()
                ),
            );
        }
        validation.require(
            mesh.is_none() || (packet.vertices.is_empty() && packet.index.is_none()),
            Error::Phase,
            format_args!("mesh has_vertex_or_index_bindings"),
        );
        // These do not depend on a successfully resolved attachment.
        for (valid, reason) in [
            (packet.area.offset.x >= 0, "negative_x"),
            (packet.area.offset.y >= 0, "negative_y"),
            (packet.area.extent.width != 0, "zero_width"),
            (packet.area.extent.height != 0, "zero_height"),
        ] {
            validation.require(valid, Error::Memory, format_args!("area {reason}"));
        }

        let attachments::Attachments {
            colors,
            depth,
            stencil,
            written,
        } = self.preflight_attachments(packet, pipeline, &mut validation);

        let limits = self.adapter.limits;
        self.validate_draw_state(packet, &limits, &mut validation);
        if mesh.is_none() {
            self.validate_vertices(packet, &mut validation);
        }

        // Both consumers observe these same immutable packet/view relationships.
        // Keep the exact result within this preflight and its one draw.
        let feedback = self.feedback_images(packet);
        let descriptors = self.preflight_bindings(
            packet,
            pipeline,
            &limits,
            &feedback,
            images,
            &mut validation,
        );
        if let Err(error) = validation.result() {
            self.log_draw_failure(packet, mesh, "preflight", error, &validation, &limits);
            return Err(error);
        }
        let super::super::descriptors::recipe::Selected {
            resolved: descriptors,
            recipe: descriptor_recipe,
        } = descriptors.ok_or(Error::Missing)?;
        let uses = self.descriptor_uses(&descriptors)?;
        Ok(ResolvedDraw {
            colors,
            depth,
            stencil,
            written,
            descriptors,
            descriptor_recipe,
            uses,
            set_layout: pipeline.ok_or(Error::Missing)?.set_layout,
            feedback,
            validation,
        })
    }
}
