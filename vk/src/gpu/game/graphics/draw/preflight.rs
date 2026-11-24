mod attachments;
mod bindings;
mod diagnostics;
mod state;

use super::super::descriptors::{ResolvedDescriptors, Uses, recipe::Prepared};
use super::*;
use std::{fmt, sync::Arc};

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

    pub(in super::super) fn checkpoint(&self) -> usize {
        self.reasons.len()
    }

    pub(in super::super) fn restore(&mut self, checkpoint: usize) {
        self.reasons.truncate(checkpoint);
    }

    fn insert_fault(&mut self, checkpoint: usize, error: Error, reason: fmt::Arguments<'_>) {
        self.reasons.insert(checkpoint, (error, reason.to_string()));
    }
}

pub(super) struct ResolvedDraw {
    pub colors: Vec<vk::RenderingAttachmentInfo<'static>>,
    pub depth: Option<vk::RenderingAttachmentInfo<'static>>,
    pub stencil: Option<vk::RenderingAttachmentInfo<'static>>,
    pub written: Vec<(u64, u32, u32, vk::ImageAspectFlags)>,
    pub bindings: DrawBindings,
    pub set_layout: vk::DescriptorSetLayout,
    pub feedback: Vec<u64>,
    pub validation: Validation,
}

pub(super) enum DrawBindings {
    Local(ResolvedDescriptors, Uses),
    Retained(Arc<Prepared>),
}

impl DrawBindings {
    pub fn resolved(&self) -> ResolvedDescriptors {
        match self {
            Self::Local(resolved, _) => resolved.clone(),
            Self::Retained(recipe) => recipe.resolved(),
        }
    }

    pub fn recipe(&self) -> Option<&Prepared> {
        match self {
            Self::Local(..) => None,
            Self::Retained(recipe) => Some(recipe),
        }
    }

    pub fn take_accesses(&mut self) -> crate::gpu::game::dependencies::Accesses<'_> {
        match self {
            Self::Local(_, uses) => {
                crate::gpu::game::dependencies::Accesses::local(std::mem::take(&mut uses.accesses))
            }
            Self::Retained(recipe) => recipe.accesses(),
        }
    }

    pub fn uses(&self) -> &Uses {
        match self {
            Self::Local(_, uses) => uses,
            Self::Retained(recipe) => &recipe.uses,
        }
    }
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
            identity,
            color_targets,
            depth_target,
        } = self.preflight_attachments(packet, pipeline, &mut validation);

        let limits = self.adapter.limits;
        self.validate_draw_state(packet, &limits, &mut validation);
        if mesh.is_none() {
            self.validate_vertices(packet, pipeline, &mut validation);
        }

        // Native roots carry buffers separately. An unrelated owner cannot
        // certify this packet, and non-heap binding paths retain local plans.
        let owner = images.filter(|o| {
            o.owns(packet.images)
                && packet.buffers.is_empty()
                && pipeline.is_some_and(|p| p.heap.is_some())
        });
        let retained = pipeline.and_then(|p| self.live_descriptor_recipe(p, owner));
        let disjoint = identity
            .as_ref()
            .zip(retained.as_deref())
            .is_some_and(|(key, recipe)| recipe.disjoint_from(key));
        let mut feedback = Vec::new();
        let mut resolved = None;
        if let Some(pipeline) = pipeline {
            if !disjoint {
                feedback = self.qualify_attachment_feedback(
                    packet,
                    pipeline,
                    &color_targets,
                    depth_target.as_ref(),
                    &mut validation,
                );
            }
            if retained.is_none() {
                resolved = Some(self.validate_descriptors(
                    &pipeline.bindings,
                    packet.buffers,
                    packet.images,
                    &limits,
                    pipeline.heap.is_some(),
                    &mut validation,
                ));
            }
        } else {
            // Without a declaration, only the supplied buffer and sampler
            // checks are independent of descriptor kind.
            for bound in packet.buffers {
                let _ = self.validate_buffer_descriptor(None, bound, &limits, &mut validation);
            }
            for bound in packet.images {
                let _ = self.validate_bound_sampler(bound, &mut validation);
            }
        }
        if let Err(error) = validation.result() {
            self.log_draw_failure(packet, mesh, "preflight", error, &validation, &limits);
            return Err(error);
        }
        let pipeline = pipeline.ok_or(Error::Missing)?;
        let bindings = if let Some(retained) = retained {
            DrawBindings::Retained(retained)
        } else {
            let resolved = resolved.ok_or(Error::Missing)?;
            let uses = self.descriptor_uses(&resolved)?;
            if let Some(owner) = owner {
                DrawBindings::Retained(Prepared::retain(
                    owner,
                    pipeline,
                    self.graphics.descriptor_liveness,
                    resolved,
                    uses,
                ))
            } else {
                DrawBindings::Local(resolved, uses)
            }
        };
        if !disjoint
            && feedback.is_empty()
            && let Some((key, recipe)) = identity.zip(bindings.recipe())
        {
            recipe.remember_disjoint(key);
        }
        Ok(ResolvedDraw {
            colors,
            depth,
            stencil,
            written,
            bindings,
            set_layout: pipeline.set_layout,
            feedback,
            validation,
        })
    }
}
