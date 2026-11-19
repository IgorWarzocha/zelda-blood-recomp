//! Bounded metadata receipts for the first captured scene's recorded operations.
use super::*;
use crate::native::DeviceSession;
use crate::native::replay::native_shader::Prepared;
use vk::graphics as g;

const OPERATIONS: usize = 128;
const BINDINGS: usize = 64;

#[derive(Default)]
pub(super) struct Trace {
    requested: Option<bool>,
    frame: Option<u64>,
    started: bool,
    operations: usize,
}

impl Trace {
    fn requested(&mut self) -> bool {
        // The startup request belongs to this trace owner. Reconfiguration
        // creates a fresh owner rather than inheriting a process-wide latch.
        *self
            .requested
            .get_or_insert_with(|| std::env::var("ZELDA_SCENE_GRAPH_TRACE").as_deref() == Ok("1"))
    }

    fn needs_plan_keys(&mut self, frame: u64) -> bool {
        // The first HDR draw selects its plans before begin() can capture it.
        // Keep their keys while the request is pending, as well as while live.
        (!self.started && self.requested()) || self.active(frame)
    }

    pub(super) fn begin(&mut self, frame: u64, image: u64) {
        if self.started || !self.requested() {
            return;
        }
        self.started = true;
        self.frame = Some(frame);
        eprintln!(
            "nvn.scene_graph begin frame={frame} hdr_image={image} operation_limit={OPERATIONS} binding_limit={BINDINGS}; recorded_metadata_not_execution, bound_alternatives_not_executed_descriptor_selection, no_extra_GPU_reads_or_waits"
        );
    }

    pub(super) fn active(&self, frame: u64) -> bool {
        self.frame == Some(frame) && self.operations < OPERATIONS
    }

    pub(super) fn finish(&mut self, frame: u64, queue: u64, consumed: bool) {
        if self.frame == Some(frame) {
            eprintln!(
                "nvn.scene_graph end frame={frame} queue={queue:#x} operations={} cap_reached={} qualified_consumer_recorded={consumed}; logical_present_boundary_not_execution",
                self.operations,
                self.operations == OPERATIONS
            );
            self.frame = None;
        }
    }
}

#[derive(Debug)]
pub(in crate::native::replay) enum Launch {
    Draw {
        area: v::Rect2D,
        viewport: v::Viewport,
        scissor: v::Rect2D,
    },
    Compute {
        groups: [u32; 3],
        indirect: Option<g::IndirectBuffer>,
    },
    Transfer,
}

pub(in crate::native::replay) struct Operation {
    header: String,
    facts: Vec<String>,
    output_serials: Vec<u64>,
}

impl Executor {
    pub(in crate::native::replay) fn scene_image_plan_keys_required(&mut self) -> bool {
        self.scene.output.is_some() && self.scene.trace.needs_plan_keys(self.scene.frame)
    }

    pub(in crate::native::replay) fn scene_graph_active(&self) -> bool {
        self.scene.trace.active(self.scene.frame)
    }

    pub(in crate::native::replay) fn snapshot_scene_operation(
        &self,
        runtime: &DeviceSession,
        launch: Launch,
        stages: &[Prepared],
        images: &[g::ImageBinding],
        outputs: &[AttachedTexture],
    ) -> Option<Operation> {
        if !self.scene_graph_active() {
            return None;
        }
        // Read the fields explicitly, so the receipt format remains independent
        // of Debug's derived representation and each extent names its domain.
        let launch = match launch {
            Launch::Draw {
                area,
                viewport,
                scissor,
            } => {
                format!("draw area={area:?} viewport={viewport:?} scissor={scissor:?}")
            }
            Launch::Compute { groups, indirect } => {
                format!(
                    "compute cpu_groups={groups:?} indirect={indirect:?}; indirect_groups_unknown={}",
                    indirect.is_some()
                )
            }
            Launch::Transfer => "texture_transfer".into(),
        };
        let header = format!(
            "command={:?} before_recorded={:?} launch={launch} captured={:?} resolved={:?}",
            self.command_cursor,
            self.gpu.recorded(),
            self.scene
                .captured
                .as_ref()
                .map(|c| (c.owner, c.image, c.extent)),
            self.scene
                .resolved
                .as_ref()
                .map(|r| (r.output.image, r.source_generation, r.consumed))
        );
        let mut facts = Vec::new();
        for stage in stages {
            facts.push(format!(
                "stage={:?} source={:02x?} receipt={}",
                stage.artifact.stage,
                stage.identity,
                stage
                    .scene_graph
                    .as_deref()
                    .unwrap_or("unavailable_before_first_scene_capture")
            ));
        }
        for binding in images.iter().take(BINDINGS) {
            facts.push(format!("binding={} element={} storage_write={:?} view={:?} sampler={:?} host_sampler_parameters_pre_vulkan_policy={:?}", binding.binding, binding.element, binding.storage_write, binding.view, binding.sampler, binding.sampler.and_then(|id| self.samplers.capture_sampler_parameters(id))));
            if let Some(view) = binding.view {
                facts.push(self.scene_view_fact(view, runtime));
            }
        }
        let mut output_serials = Vec::new();
        let stage_outputs = stages.iter().flat_map(|stage| &stage.image_writes);
        let output_count =
            outputs.len() + stages.iter().map(|s| s.image_writes.len()).sum::<usize>();
        for attached in outputs.iter().chain(stage_outputs).take(BINDINGS) {
            let serial = attached.serial.value();
            let owner = self.operation_textures.owner(serial);
            let image = self.memory.images.get(&owner).map(|t| t.id);
            let generation = image.map(|id| self.gpu.texture_write_generation(id));
            output_serials.push(serial);
            facts.push(format!("output attached={attached:?} owner={owner} image={image:?} pre_write_generation={generation:?} description={:?}", runtime.shared.textures.get(&serial).map(|t| t.desc)));
        }
        facts.push(format!(
            "omitted_bindings={} omitted_outputs={}",
            images.len().saturating_sub(BINDINGS),
            output_count.saturating_sub(BINDINGS)
        ));
        Some(Operation {
            header,
            facts,
            output_serials,
        })
    }

    pub(in crate::native::replay) fn snapshot_scene_transfer(
        &self,
        runtime: &DeviceSession,
        body: &crate::record::Body,
    ) -> Option<Operation> {
        use crate::record::Body;
        if !self.scene_graph_active() {
            return None;
        }
        let (inputs, outputs) = match body {
            Body::CopyT2T(copy) => (
                vec![AttachedTexture {
                    serial: copy.src,
                    view: copy.src_view,
                }],
                vec![AttachedTexture {
                    serial: copy.dst,
                    view: copy.dst_view,
                }],
            ),
            Body::CopyB2T(copy) => (
                Vec::new(),
                vec![AttachedTexture {
                    serial: copy.texture,
                    view: copy.view,
                }],
            ),
            Body::CopyT2B(copy) => (
                vec![AttachedTexture {
                    serial: copy.texture,
                    view: copy.view,
                }],
                Vec::new(),
            ),
            Body::ClearTex(clear) => (
                Vec::new(),
                vec![AttachedTexture {
                    serial: clear.texture,
                    view: clear.view,
                }],
            ),
            _ => return None,
        };
        let mut receipt =
            self.snapshot_scene_operation(runtime, Launch::Transfer, &[], &[], &outputs)?;
        receipt.header.push_str(&format!(" transfer={body:?}"));
        for attached in inputs {
            let owner = self.operation_textures.owner(attached.serial.value());
            let image = self.memory.images.get(&owner).map(|t| t.id);
            receipt.facts.push(format!("transfer_input={attached:?} owner={owner} image={image:?} pre_write_generation={:?} storage_description={:?}", image.map(|id| self.gpu.texture_write_generation(id)), runtime.shared.textures.get(&attached.serial.value()).map(|t| (t.storage, t.desc))));
        }
        Some(receipt)
    }

    pub(in crate::native::replay) fn trace_scene_operation(&mut self, receipt: Option<Operation>) {
        let Some(receipt) = receipt else { return };
        self.scene.trace.operations += 1;
        let operation = self.scene.trace.operations;
        let frame = self.scene.frame;
        eprintln!(
            "nvn.scene_graph operation frame={frame} op={operation} after_recorded={:?} {}",
            self.gpu.recorded(),
            receipt.header
        );
        for fact in receipt.facts {
            eprintln!("nvn.scene_graph fact frame={frame} op={operation} {fact}");
        }
        for serial in receipt.output_serials {
            let owner = self.operation_textures.owner(serial);
            let image = self.memory.images.get(&owner).map(|t| t.id);
            eprintln!(
                "nvn.scene_graph output_recorded frame={frame} op={operation} serial={serial} owner={owner} image={image:?} post_write_generation={:?}",
                image.map(|id| self.gpu.texture_write_generation(id))
            );
        }
        if operation == OPERATIONS {
            eprintln!(
                "nvn.scene_graph exhausted frame={frame} operations={OPERATIONS}; subsequent_operations_omitted, graph_incomplete_until_present"
            );
        }
    }

    fn scene_view_fact(&self, view: u64, runtime: &DeviceSession) -> String {
        let found = self.memory.images.iter().find_map(|(&owner, texture)| {
            texture
                .views
                .values()
                .find(|v| v.id == view)
                .map(|v| (owner, texture, v))
        });
        if let Some((owner, texture, native_view)) = found {
            let spec = &native_view.specification;
            format!(
                "view={view} owner={owner} image={} pre_write_generation={:?} view_format={:?} view_kind={:?} view_aspect={:?} view_base_level={} view_levels={} view_base_layer={} view_layers={} view_components={:?} view_usage={:?} storage_description={:?}",
                texture.id,
                self.gpu.texture_write_generation(texture.id),
                spec.format,
                spec.kind,
                spec.aspect,
                spec.base_level,
                spec.levels,
                spec.base_layer,
                spec.layers,
                spec.components,
                spec.usage,
                runtime
                    .shared
                    .textures
                    .get(&owner)
                    .map(|t| (t.storage, t.desc))
            )
        } else {
            format!("view={view} identity=unavailable; no_image_ancestry_inferred")
        }
    }
}
