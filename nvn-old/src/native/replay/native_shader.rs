//! Original Ampere sources and queue-owned physical resource roots.
use crate::native::DeviceSession;
mod admission;
pub(super) use admission::Admission;
mod bank_bytes;
pub(super) use bank_bytes::BankBytes;
mod banks;
pub(super) mod compute;
pub(super) mod constants;
mod driver;
pub(super) mod fork;
pub(super) mod images;
mod memory;
mod pointer_reads;
mod product;
mod programs;
pub(super) use programs::Programs;
mod readonly_inputs;
pub(super) use memory::Bounds as ScalarBounds;
pub(in crate::native) use memory::{PreparedGlobals, PreparedMixedGlobals};
pub(super) use pointer_reads::Caller as PointerReadCaller;
pub(super) use pointer_reads::Reads as PointerReads;
pub(super) use product::{LinkedStage, QualifiedSpecialization, StageImages, StageProduct};
pub(super) use readonly_inputs::{InputKind, ReadOnlyInputs};
pub(super) mod metadata;
pub(super) mod pipeline;
pub(super) mod recipes;
mod state_arena;
mod state_specialization;

use super::{Error, Executor, Range, storage_fault};
use banks::Banks;
use shader::native as n;
use std::sync::Arc;
use vk::graphics::{self as g, api as v};

pub(super) struct Prepared {
    pub product: Arc<metadata::Product>,
    pub root: u64,
    pub state_specialization: vk::NativeStageSpecialization,
    pub state: u64,
    pub uses: Vec<vk::NativeBufferUse>,
    pub images: g::ImageBindings,
    pub written: Vec<(u64, u64, u64)>,
    pub image_writes: Vec<crate::record::AttachedTexture>,
    pub fault: storage_fault::Check,
    /// Private C0 storage for ordered launch-parameter copies and companion overlays.
    pub driver: Option<(u64, u64, u64)>,
    pub diagnostic_constants: crate::native::frame_dump::physical::Constants,
    pub scene_graph: Option<String>,
    diagnostic_image_plan: Option<Arc<images::Plan>>,
    snapshot: Option<Arc<fork::Snapshot>>,
}

impl std::ops::Deref for Prepared {
    type Target = metadata::Product;
    fn deref(&self) -> &Self::Target {
        &self.product
    }
}

pub(super) fn flags(stage: n::Stage) -> v::ShaderStageFlags {
    match stage {
        n::Stage::Vertex => v::ShaderStageFlags::VERTEX,
        n::Stage::TessControl => v::ShaderStageFlags::TESSELLATION_CONTROL,
        n::Stage::TessEval => v::ShaderStageFlags::TESSELLATION_EVALUATION,
        n::Stage::Geometry => v::ShaderStageFlags::GEOMETRY,
        n::Stage::Fragment => v::ShaderStageFlags::FRAGMENT,
        n::Stage::Compute => v::ShaderStageFlags::COMPUTE,
        n::Stage::Task => v::ShaderStageFlags::TASK_EXT,
        n::Stage::Mesh => v::ShaderStageFlags::MESH_EXT,
    }
}

pub(in crate::native) fn portable_stage(stage: n::Stage) -> shader::Stage {
    match stage {
        n::Stage::Vertex => shader::Stage::Vertex,
        n::Stage::TessControl => shader::Stage::TessControl,
        n::Stage::TessEval => shader::Stage::TessEval,
        n::Stage::Geometry => shader::Stage::Geometry,
        n::Stage::Fragment => shader::Stage::Fragment,
        n::Stage::Compute => shader::Stage::Compute,
        n::Stage::Task => shader::Stage::Task,
        n::Stage::Mesh => shader::Stage::Mesh,
    }
}

fn compiler_error(error: n::Error) -> Error {
    Error::Unsupported(format!("native Ampere compiler: {error:?}"))
}

pub(super) fn bytes(words: impl IntoIterator<Item = u32>) -> Vec<u8> {
    words.into_iter().flat_map(u32::to_le_bytes).collect()
}

impl Executor {
    fn native_use(
        &self,
        binding: (u64, u64, u64),
        write: bool,
        stage: n::Stage,
        uses: &mut Vec<vk::NativeBufferUse>,
    ) -> Result<u64, Error> {
        let (buffer, offset, size) = binding;
        let address = self
            .gpu
            .buffer_device_address(buffer, offset, size)
            .map_err(Error::Renderer)?;
        uses.push(vk::NativeBufferUse {
            buffer,
            offset,
            size,
            write,
            stages: flags(stage),
        });
        Ok(address)
    }

    pub(super) fn prepare_native_shader_admitted(
        &mut self,
        runtime: &DeviceSession,
        serial: u64,
        source: &n::Source,
        input: StageProduct,
        dispatch_groups: Option<[u32; 3]>,
        private_driver: bool,
        companion: bool,
        transients: &mut Vec<u64>,
        admission: &mut Admission,
        readonly: Option<&ReadOnlyInputs>,
    ) -> Result<Prepared, Error> {
        let mut timing = super::phase_profile::Span::begin("native-stage", "analysis-capabilities");
        timing.resource(serial, source.code().len() as u64);
        let StageProduct {
            product,
            image_plan,
            mut banks,
            ..
        } = self.refresh_native_shader_product(runtime, source, input)?;
        let identity = source.identity();
        let info = product.source_plan.analysis.program;
        let artifact = &product.artifact;
        if platform::frame_trace::event_enabled("native_stage_source") {
            let interface = &artifact.interface;
            platform::frame_trace::event(
                "native_stage_source",
                format_args!(
                    "program={serial} source={identity:02x?} stage={:?} global_access={} unresolved_global_access={} descriptor_declarations={} artifact_fingerprint={:02x?} control_flow={:?} spirv_words={} local_bytes={} shared_bytes={} constant_banks={} indexed_constant_banks={}",
                    info.stage,
                    product.source_plan.analysis.global_access,
                    product.source_plan.analysis.unresolved_global_access,
                    image_plan.declarations.len(),
                    artifact.fingerprint,
                    interface.control_flow,
                    artifact.spirv.len(),
                    interface.local_bytes,
                    interface.shared_bytes,
                    interface.constants.len(),
                    interface
                        .constants
                        .iter()
                        .filter(|bank| bank.indexed)
                        .count(),
                ),
            );
        }
        let capture_scalars = product.specialization.fault_capture;
        timing.advance("fault-context");
        let stage = info.stage.nvn_index();
        let mut uses = Vec::new();
        let mut diagnostic_constants =
            crate::native::frame_dump::physical::Constants::new(runtime, identity);
        let mut fault_context = storage_fault::NativeContext::new(
            runtime,
            &mut self.native_fault_mappings,
            &self.active.native_bank_bytes,
            serial,
            info,
            &self.active.ubos[stage][..usize::from(info.driver.uniform_buffers)],
            &self.active.ssbos[stage][..usize::from(info.driver.storage_buffers)],
            storage_fault::NativeRecording {
                command: self.producer_command,
                replay_epoch: runtime.active_replay_epoch().ok(),
                recorded: self.gpu.recorded(),
            },
            storage_fault::NativeContext::detail_requested(
                runtime,
                identity,
                info.stage,
                capture_scalars,
            )?,
        );
        timing.advance("constant-banks");
        let mut root = n::RootState::default();
        if matches!(info.stage, n::Stage::Task | n::Stage::Mesh) {
            root.first_mesh_group = self.active.graphics.native_mesh_first();
        }
        if info.stage == n::Stage::Fragment {
            let (function, reference) = self.active.graphics.native_alpha_state();
            if !(1..=8).contains(&function) {
                return Err(Error::Argument.context("native alpha comparison function"));
            }
            root.flags = function;
            root.alpha_reference = reference;
        }
        let mut arena = state_arena::Banks::new();
        // Scene reconstruction needs editable C0 only for its actual candidates.
        // Indirect launches keep their independent driver patch requirement.
        let private_driver = private_driver || companion;
        let mut driver = None;
        for constant in &artifact.interface.constants {
            let bank = usize::from(constant.bank);
            if bank >= n::CBUF_COUNT {
                return Err(Error::Unsupported(format!(
                    "native constant bank {bank} exceeds root ABI"
                )));
            }
            let data = match bank {
                0 => banks.driver(self, dispatch_groups)?,
                1 => {
                    let Some(binding) = self.native_constants(source, info, transients)? else {
                        continue;
                    };
                    root.constants[bank] = n::ConstantBank {
                        address: self.native_use(binding, false, info.stage, &mut uses)?,
                        bytes: info.constants_bytes,
                        flags: n::ACCESS_READ,
                    };
                    diagnostic_constants.external(
                        bank,
                        binding.0,
                        binding.1,
                        root.constants[bank].bytes,
                        None,
                    );
                    continue;
                }
                2 if info.stage != n::Stage::Compute => banks.data(self, 2)?,
                17 if stage != 2 => banks.data(self, 17)?,
                3..=17 => {
                    let range = self.active.ubos[stage][bank - 3];
                    if range.size == 0 || range.address == 0 {
                        continue;
                    }
                    let binding =
                        admission.constant(self, runtime, range, constant, transients, readonly)?;
                    root.constants[bank] = n::ConstantBank {
                        address: self.native_use(binding, false, info.stage, &mut uses)?,
                        bytes: u32::try_from(range.size)
                            .map_err(|_| Error::Argument)?
                            .min(u32::try_from(binding.2).map_err(|_| Error::Argument)?),
                        flags: n::ACCESS_READ,
                    };
                    diagnostic_constants.external(
                        bank,
                        binding.0,
                        binding.1,
                        root.constants[bank].bytes,
                        Some(range.address),
                    );
                    continue;
                }
                // Unavailable flat/indexed alternatives are not zero-filled
                // banks. The executed native guard owns their actual verdict.
                _ => continue,
            };
            if data.is_empty() {
                continue;
            }
            let owner = banks.owner(bank)?;
            if bank == 0 && fault_context.detailed() {
                fault_context.driver_owner(banks.driver_owner()?);
            }
            if bank == 0 && private_driver {
                driver = Some(arena.bank(bank, owner)?);
            } else {
                let binding = self.immutable_host_binding(&owner, transients)?;
                root.constants[bank] = n::ConstantBank {
                    address: self.native_use(binding, false, info.stage, &mut uses)?,
                    bytes: u32::try_from(binding.2).map_err(|_| Error::Argument)?,
                    flags: n::ACCESS_READ,
                };
                diagnostic_constants.external(
                    bank,
                    binding.0,
                    binding.1,
                    root.constants[bank].bytes,
                    None,
                );
            }
        }
        timing.advance("global-span-admission");
        let mut spans = Vec::new();
        let mut written = Vec::new();
        let (unresolved_global_access, hints) = self.native_global_spans(
            runtime,
            serial,
            source,
            &product.source_plan,
            &mut banks,
            &mut uses,
            &mut written,
            &mut spans,
            &mut diagnostic_constants,
            transients,
            &mut fault_context,
            admission,
            // Texel views can add overlapping pool-backed global spans later.
            // Keep their original single-owner map normalization unchanged.
            readonly.filter(|_| {
                image_plan
                    .specializations
                    .iter()
                    .all(|spec| spec.shape != n::ImageShape::Buffer)
            }),
        )?;
        timing.advance("image-resources");
        let (images, image_writes) = self
            .native_image_resources(
                runtime,
                info.stage,
                identity,
                banks.handle_recovery,
                &image_plan,
                &mut uses,
                &mut written,
                &mut spans,
                unresolved_global_access,
                transients,
            )
            .map_err(|error| {
                error.context(format!(
                    "native image resources source={identity:02x?} stage={:?}",
                    info.stage
                ))
            })?;
        timing.advance("image-map");
        (root.image_address, root.image_count) =
            self.native_image_map(&image_plan, info.stage, &mut uses, transients)?;
        timing.advance("span-map-normalization");
        memory::normalize_spans(&mut spans)?;
        if info.stage == n::Stage::Compute {
            diagnostic_constants.memory_prefixes(
                runtime,
                &spans,
                &[1u8, 2, 3].map(|slot| {
                    let range = self.active.ssbos[stage][usize::from(slot)];
                    (slot, range.address, range.size)
                }),
            )?;
        } else if artifact.interface.global_access & n::ACCESS_READ != 0 {
            diagnostic_constants.graphics_memory(runtime, serial, stage, &spans)?;
        }
        timing.advance("root-map-serialization");
        let fork_arena = companion.then(|| arena.snapshot());
        let hints = hints.resolve(&spans);
        let arena = arena.finish(&hints, &spans, capture_scalars)?;
        let state_id = self.id()?;
        let fault_offset = arena.fault_offset();
        let state_size = arena.size();
        let cookie = storage_fault::NativeContext::cookie(state_id);
        let mut address = 0;
        timing.advance("root-arena-allocation");
        self.gpu
            .create_filled_snapshot_buffer(state_id, state_size, |base, write| {
                address = base;
                arena.fill(base, write, &mut root, cookie)
            })
            .map_err(Error::Renderer)?;
        timing.advance("root-use-fault-metadata");
        let snapshot = fork_arena.map(|bytes| {
            Arc::new(fork::Snapshot {
                arena: bytes,
                root: root.clone(),
                internal_banks: arena.internal_banks(),
                spans: spans.clone(),
                serial,
                producer: self.producer_fact(runtime),
            })
        });
        self.note_scene_fork_preparation(
            companion,
            !private_driver && root.constants[0].bytes != 0,
        );
        diagnostic_constants.internal(state_id, address, state_size, &root);
        transients.push(state_id);
        uses.push(vk::NativeBufferUse {
            buffer: state_id,
            offset: 0,
            size: state_size,
            write: true,
            stages: flags(info.stage),
        });
        fault_context.allocation(
            state_id,
            state_size,
            address,
            fault_offset,
            &root,
            &spans,
            &uses,
        );
        let state_specialization = state_specialization::snapshot(info.stage, &root);
        let root = address;
        let driver = driver.map(|(offset, size)| (state_id, offset, u64::from(size)));
        let scene_graph = self.scene_graph_active().then(|| {
            self.native_image_plans.scene_receipt(
                &image_plan,
                source,
                &product.source_plan.analysis,
            )
        });
        let fault = storage_fault::native_check(
            state_id,
            fault_offset,
            portable_stage(info.stage),
            source.identity(),
            fault_context,
            capture_scalars,
        );
        diagnostic_constants.retain_bindings(|| fault.binding_capture());
        Ok(Prepared {
            product,
            root,
            state_specialization,
            state: state_id,
            uses,
            images,
            written,
            image_writes,
            fault,
            driver,
            diagnostic_constants,
            scene_graph,
            // Move the exact admitted plan only for configured capture. Normal
            // preparation drops this owner at the same return boundary.
            diagnostic_image_plan: runtime.frame_dump.is_some().then_some(image_plan),
            snapshot,
        })
    }
}

fn append_state(arena: &mut Vec<u8>, data: &[u8]) -> Result<(u64, u32), Error> {
    let size = u32::try_from(data.len()).map_err(|_| Error::Argument)?;
    let offset = arena.len().checked_add(15).ok_or(Error::Argument)? & !15;
    arena.resize(offset, 0);
    arena.extend_from_slice(data);
    Ok((offset as u64, size))
}

fn unavailable_memory(error: &Error) -> bool {
    match error {
        Error::Memory { .. } => true,
        Error::Context { source, .. } => unavailable_memory(source),
        _ => false,
    }
}
