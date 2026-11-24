use super::super::super::descriptors::recipe::AttachmentKey;
use super::super::super::pipeline::Pipeline;
use super::super::feedback::TargetSpan;
use super::bindings::AdmittedTarget;
use super::*;

pub(super) struct Attachments {
    pub colors: Vec<vk::RenderingAttachmentInfo<'static>>,
    pub depth: Option<vk::RenderingAttachmentInfo<'static>>,
    pub stencil: Option<vk::RenderingAttachmentInfo<'static>>,
    pub written: Vec<(u64, u32, u32, vk::ImageAspectFlags)>,
    pub identity: Option<AttachmentKey>,
    pub color_targets: ColorTargets,
    pub depth_target: Option<AdmittedTarget>,
}

#[derive(Default)]
pub(super) struct ColorTargets {
    slots: [Option<AdmittedTarget>; 8],
    // Preserve diagnostics for every target in malformed oversized packets.
    extra: Vec<AdmittedTarget>,
}

impl ColorTargets {
    fn push(&mut self, target: AdmittedTarget) {
        if let Some(slot) = self.slots.get_mut(target.slot) {
            *slot = Some(target);
        } else {
            self.extra.push(target);
        }
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = &AdmittedTarget> {
        self.slots.iter().flatten().chain(&self.extra)
    }
}

impl GameRenderer {
    pub(super) fn preflight_attachments(
        &self,
        packet: &DrawPacket<'_>,
        pipeline: Option<&Pipeline>,
        validation: &mut Validation,
    ) -> Attachments {
        let mut colors = Vec::new();
        let mut written = Vec::new();
        let mut color_targets = ColorTargets::default();
        let mut identity = (packet.colors.len() <= 8).then(AttachmentKey::default);
        for (slot, target) in packet.colors.iter().enumerate() {
            let format = pipeline.and_then(|p| p.colors.get(slot)).copied();
            let Some(view_id) = target.view else {
                validation.require(
                    format.is_none_or(|f| f == vk::Format::UNDEFINED),
                    Error::Pipeline,
                    format_args!("color[{slot}] absent_view_for_format={format:?}"),
                );
                validation.require(
                    target.clear.is_none(),
                    Error::Pipeline,
                    format_args!("color[{slot}] clear_without_view"),
                );
                colors.push(
                    vk::RenderingAttachmentInfo::default()
                        .load_op(vk::AttachmentLoadOp::DONT_CARE)
                        .store_op(vk::AttachmentStoreOp::DONT_CARE),
                );
                continue;
            };
            if let Some(view) = self.validate_target(
                view_id,
                packet.area,
                vk::ImageUsageFlags::COLOR_ATTACHMENT,
                vk::ImageAspectFlags::COLOR,
                target.clear.is_some(),
                validation,
            ) {
                color_targets.push(AdmittedTarget {
                    slot,
                    view_id,
                    span: TargetSpan::new(view),
                });
                if let Some(key) = &mut identity {
                    key.colors[slot] = Some(view.identity);
                }
                if let Some(pipeline) = pipeline {
                    let actual = self.graphics.images[&view.image].samples;
                    validation.require(
                        actual == pipeline.samples,
                        Error::Pipeline,
                        format_args!(
                            "color[{slot}] sample count {actual:?} pipeline={:?}",
                            pipeline.samples
                        ),
                    );
                }
                validation.require(format.is_none_or(|f| view.format == f), Error::Pipeline, format_args!("color[{slot}] view={view_id:#x} format_mismatch expected={format:?} actual={:?}", view.format));
                validation.require(
                    view.aspect == vk::ImageAspectFlags::COLOR,
                    Error::Pipeline,
                    format_args!("color[{slot}] view={view_id:#x} non_color_aspect"),
                );
                for (previous, &(image, level, layer, _)) in written.iter().enumerate() {
                    validation.require((image, level, layer) != (view.image, view.base_level, view.base_layer), Error::Unsupported, format_args!("color[{slot}] duplicate_attachment previous_written={previous} image={:#x} level={} layer={}", view.image, view.base_level, view.base_layer));
                }
                written.push((
                    view.image,
                    view.base_level,
                    view.base_layer,
                    vk::ImageAspectFlags::COLOR,
                ));
                colors.push(
                    vk::RenderingAttachmentInfo::default()
                        .image_view(view.handle)
                        .image_layout(vk::ImageLayout::GENERAL)
                        .load_op(if target.clear.is_some() {
                            vk::AttachmentLoadOp::CLEAR
                        } else {
                            vk::AttachmentLoadOp::LOAD
                        })
                        .store_op(vk::AttachmentStoreOp::STORE)
                        .clear_value(vk::ClearValue {
                            color: vk::ClearColorValue {
                                float32: target.clear.unwrap_or_default(),
                            },
                        }),
                );
            }
        }
        let mut depth = None;
        let mut stencil = None;
        let mut depth_target = None;
        if let Some(target) = &packet.depth {
            let mut aspects = vk::ImageAspectFlags::empty();
            if let Some(pipeline) = pipeline {
                if pipeline.depth != vk::Format::UNDEFINED {
                    aspects |= vk::ImageAspectFlags::DEPTH;
                }
                if pipeline.stencil != vk::Format::UNDEFINED {
                    aspects |= vk::ImageAspectFlags::STENCIL;
                }
                validation.require(
                    !aspects.is_empty(),
                    Error::Pipeline,
                    format_args!("depth attachment_without_pipeline_depth_stencil"),
                );
            }
            if let Some((d, _)) = target.clear {
                validation.require(
                    d.is_finite() && (0.0..=1.0).contains(&d),
                    Error::Unsupported,
                    format_args!("depth clear_out_of_range value={d:?}"),
                );
            }
            if let Some(view) = self.validate_target(
                target.view,
                packet.area,
                vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT,
                aspects,
                target.clear.is_some(),
                validation,
            ) {
                depth_target = Some(AdmittedTarget {
                    slot: 0,
                    view_id: target.view,
                    span: TargetSpan::new(view),
                });
                if let Some(key) = &mut identity {
                    key.depth = Some(view.identity);
                }
                if let Some(pipeline) = pipeline {
                    let actual = self.graphics.images[&view.image].samples;
                    validation.require(
                        actual == pipeline.samples,
                        Error::Pipeline,
                        format_args!(
                            "depth/stencil sample count {actual:?} pipeline={:?}",
                            pipeline.samples
                        ),
                    );
                    for (format, aspect) in [
                        (pipeline.depth, vk::ImageAspectFlags::DEPTH),
                        (pipeline.stencil, vk::ImageAspectFlags::STENCIL),
                    ] {
                        if format != vk::Format::UNDEFINED {
                            validation.require(view.format == format, Error::Pipeline, format_args!("depth view={:#x} format_mismatch aspect={aspect:?} expected={format:?} actual={:?}", target.view, view.format));
                            validation.require(
                                view.aspect.contains(aspect),
                                Error::Pipeline,
                                format_args!(
                                    "depth view={:#x} missing_aspect={aspect:?}",
                                    target.view
                                ),
                            );
                        }
                    }
                }
                let (d, s) = target.clear.unwrap_or_default();
                let info = vk::RenderingAttachmentInfo::default()
                    .image_view(view.handle)
                    .image_layout(vk::ImageLayout::GENERAL)
                    .load_op(if target.clear.is_some() {
                        vk::AttachmentLoadOp::CLEAR
                    } else {
                        vk::AttachmentLoadOp::LOAD
                    })
                    .store_op(vk::AttachmentStoreOp::STORE)
                    .clear_value(vk::ClearValue {
                        depth_stencil: vk::ClearDepthStencilValue {
                            depth: d,
                            stencil: s,
                        },
                    });
                if aspects.contains(vk::ImageAspectFlags::DEPTH) {
                    depth = Some(info);
                }
                if aspects.contains(vk::ImageAspectFlags::STENCIL) {
                    stencil = Some(info);
                }
                written.push((view.image, view.base_level, view.base_layer, aspects));
            }
        } else if let Some(pipeline) = pipeline {
            validation.require(
                pipeline.depth == vk::Format::UNDEFINED
                    && pipeline.stencil == vk::Format::UNDEFINED,
                Error::Missing,
                format_args!("depth_stencil attachment_missing"),
            );
        }

        Attachments {
            colors,
            depth,
            stencil,
            written,
            identity,
            color_targets,
            depth_target,
        }
    }
}
