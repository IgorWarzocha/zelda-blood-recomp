//! Bounded immutable diagnostic facts; never guest-operation admission proofs.
// Fields are intentionally consumed only by fault-time Debug formatting.
#![allow(dead_code)]
use super::{ReplayEpoch, virtual_pool::Span};
use std::{
    collections::VecDeque,
    sync::{Arc, Weak},
};

#[derive(Clone, Copy, Debug)]
pub(in crate::native) struct Command {
    pub queue: u64,
    pub submission: u64,
    pub cursor: usize,
    pub operation: &'static str,
    pub parameters: Option<(&'static str, [u64; 4])>,
}

#[derive(Debug)]
pub(in crate::native) struct Producer {
    pub command: Option<Command>,
    pub compute_key: Option<shader::CacheKey>,
    pub native_sources: Vec<(shader::native::Stage, [u8; 32])>,
    pub native_pipeline: Option<Arc<NativePipeline>>,
    pub bound_programs: [Option<u64>; 8],
    pub epoch: Option<ReplayEpoch>,
    pub recorded: Option<vk::Recorded>,
}

/// Present diagnostics retain shared compiler artifacts, not copied shaders or
/// recursive ownership of prior frames' producer graphs.
pub(in crate::native) struct NativePipeline {
    pub pipeline: u64,
    pub stages: Vec<([u8; 32], Arc<shader::native::Artifact>)>,
    pub outputs: Vec<(u64, u64)>, // texture serial, actual GPU image
    pub output_generations: Vec<(u64, u64)>, // image, write generation after this operation
    pub images: Vec<ImageInput>,
    pub omitted_images: usize,
}

impl std::fmt::Debug for NativePipeline {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.debug_struct("NativePipeline")
            .field("pipeline", &self.pipeline)
            .field("outputs_serial_image", &self.outputs)
            .field("output_generations", &self.output_generations)
            .field("images", &self.images)
            .field("omitted_images", &self.omitted_images)
            .finish_non_exhaustive()
    }
}

#[derive(Debug)]
pub(in crate::native) struct ImageInput {
    pub binding: u32,
    pub element: u32,
    /// Exact admitted plan entry; not proof of executed descriptor selection.
    pub guest_texture_handle: Option<u32>,
    pub descriptor_kind: Option<i32>,
    pub view: Option<u64>,
    pub sampler: Option<u64>,
    pub texture: Option<ImageIdentity>,
    pub writers: Vec<ImageWriter>,
    pub omitted_writers: u64,
    pub omitted_spans: usize,
    pub provenance_error: Option<String>,
}

/// Flat post-native-operation identity. It owns no resource or producer graph.
/// The observed prefix may include diagnostic work; it is not an exact draw
/// ticket, completion proof, or proof of a store to any particular texel.
#[derive(Debug)]
pub(in crate::native) struct ImageProducer {
    pub image: u64,
    pub write_generation: u64,
    pub command: Option<Command>,
    pub pipeline: u64,
    pub native_sources: Vec<(shader::native::Stage, [u8; 32])>,
    pub observed_post_operation_prefix: vk::Recorded,
}

#[derive(Clone, Debug)]
pub(in crate::native) struct ImageIdentity {
    pub serial: u64,
    pub image: u64,
    pub write_generation: Option<u64>,
    pub recorded_writer: Option<Arc<ImageProducer>>,
    pub storage: u64,
    pub description: super::texture_layout::TexDesc,
    pub native_format: vk::graphics::api::Format,
    pub native_view: ImageView,
    pub view_key: Vec<u8>,
}

#[derive(Clone, Copy, Debug)]
pub(in crate::native) struct ImageView {
    pub format: vk::graphics::api::Format,
    pub kind: vk::graphics::api::ImageViewType,
    pub aspect: vk::graphics::api::ImageAspectFlags,
    pub base_level: u32,
    pub levels: u32,
    pub base_layer: u32,
    pub layers: u32,
    pub components: vk::graphics::api::ComponentMapping,
    pub usage: vk::graphics::api::ImageUsageFlags,
}

impl From<&vk::graphics::TextureView> for ImageView {
    fn from(view: &vk::graphics::TextureView) -> Self {
        Self {
            format: view.format,
            kind: view.kind,
            aspect: view.aspect,
            base_level: view.base_level,
            levels: view.levels,
            base_layer: view.base_layer,
            layers: view.layers,
            components: view.components,
            usage: view.usage,
        }
    }
}

#[derive(Debug)]
pub(in crate::native) struct ImageWriter {
    pub span: Span,
    pub kind: &'static str,
    pub command: Option<Command>,
    pub pipeline: Option<u64>,
    pub native_sources: Vec<(shader::native::Stage, [u8; 32])>,
    pub recorded: Option<vk::Recorded>,
}

#[derive(Clone, Debug)]
pub(in crate::native) struct Invalidation {
    pub kind: &'static str,
    pub epoch: u64,
    pub ticket: Option<u64>,
    pub serial: u64,
    pub offset: u64,
    pub size: u64,
    pub producer: Option<Arc<Producer>>,
    pub producer_metadata_retired: bool,
}

pub(in crate::native) struct Mutation {
    pub epoch: u64,
    pub ticket: u64,
    pub serial: u64,
    pub offset: u64,
    pub size: u64,
    pub kind: &'static str,
    pub producer: Option<Weak<Producer>>,
}

impl Mutation {
    pub fn facts(&self) -> Invalidation {
        let producer = self.producer.as_ref().and_then(Weak::upgrade);
        Invalidation {
            kind: self.kind,
            epoch: self.epoch,
            ticket: (self.ticket != u64::MAX).then_some(self.ticket),
            serial: self.serial,
            offset: self.offset,
            size: self.size,
            producer_metadata_retired: self.producer.is_some() && producer.is_none(),
            producer,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(in crate::native) struct Inputs {
    pub packet_ticket_epoch_cpu_epoch: Option<(u64, u64, u64)>,
    pub captures: Vec<Capture>,
    pub omitted_captures: usize,
}

#[derive(Clone, Debug)]
pub(in crate::native) struct Capture {
    pub serial: u64,
    pub offset: u64,
    pub canonical_version_observed: u64,
    pub source_identity: usize,
    pub requested_bytes: u64,
    pub valid_bytes: u64,
    pub cpu_delta_claim_bytes: u64,
}

#[derive(Clone, Debug)]
pub(in crate::native) struct Writer {
    pub kind: &'static str,
    pub span: Span,
    pub image_views: Vec<crate::record::AttachedTexture>,
    pub omitted_image_views: usize,
    pub producer: Arc<Producer>,
    pub inputs_before_write: Inputs,
}

#[derive(Default)]
pub(in crate::native) struct Writers {
    // Published writer facts never mutate. Fault contexts retain this owner
    // instead of copying every input-capture and image-view vector per stage.
    pub records: VecDeque<Arc<Writer>>,
    pub omitted: u64,
}

#[derive(Clone, Debug, Default)]
pub(in crate::native) struct RangeFacts {
    pub queued_inputs: Inputs,
    pub invalidations: Vec<(u64, u64, Option<Invalidation>, Option<Invalidation>)>,
    pub writers: Vec<Arc<Writer>>,
    pub omitted_writers: u64,
}
