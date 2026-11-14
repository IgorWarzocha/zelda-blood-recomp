//! Original Ampere sources and queue-owned physical resource roots.
pub(super) mod compute;
pub(super) mod constants;
mod driver;
pub(super) mod images;
mod memory;
mod pointer_reads;
pub(super) use memory::Bounds as ScalarBounds;
pub(super) use pointer_reads::Reads as PointerReads;
pub(super) mod metadata;
pub(super) mod pipeline;
pub(super) mod recipes;
mod state_specialization;

use super::{Error, Executor, Range, Runtime, storage_fault};
use shader::native as n;
use std::sync::Arc;
use vk::graphics::{self as g, api as v};

pub(super) struct Prepared {
    pub product: Arc<metadata::Product>,
    pub root: u64,
    pub state_specialization: vk::NativeStageSpecialization,
    pub state: u64,
    pub uses: Vec<vk::NativeBufferUse>,
    pub images: Vec<g::ImageBinding>,
    pub written: Vec<(u64, u64, u64)>,
    pub image_writes: Vec<crate::record::AttachedTexture>,
    pub fault: storage_fault::Check,
    pub driver: Option<(u64, u64, u64)>,
    pub diagnostic_constants: crate::native::frame_dump::physical::Constants,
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

    pub(super) fn prepare_native_shader(
        &mut self,
        runtime: &Runtime,
        serial: u64,
        source: &n::Source,
        mut specialization: n::Specialization,
        dispatch_groups: Option<[u32; 3]>,
        transients: &mut Vec<u64>,
    ) -> Result<Prepared, Error> {
        let mut timing = super::phase_profile::Span::begin("native-stage", "analysis-capabilities");
        timing.resource(serial, source.code().len() as u64);
        let identity = source.identity();
        self.native_compiler.remember(source).map_err(|error| {
            Error::Unsupported(format!("native original source persistence: {error}"))
                .context(format!("original native source={identity:02x?}"))
        })?;
        let source_error = |error| {
            compiler_error(error).context(format!("original native source={identity:02x?}"))
        };
        let analysis = source.analysis().map_err(source_error)?;
        let info = analysis.program;
        if info.driver.storage_buffers > 16 || info.driver.uniform_buffers > 16 {
            return Err(Error::Argument.context("native NVN2 buffer-table capacity"));
        }
        let caps = self.gpu.native_capabilities();
        specialization.dynamic_texture_offsets = caps.dynamic_texture_offsets;
        if !caps.buffer_device_address || !caps.shader_stages.contains(flags(info.stage)) {
            return Err(Error::Unsupported(format!(
                "native Ampere device capability missing for {:?}",
                info.stage
            )));
        }
        specialization.subgroup_size = if caps.subgroup32_stages.contains(flags(info.stage)) {
            32
        } else {
            caps.subgroup_size
        };
        specialization.cooperative_matrix = caps.cooperative_matrix;
        specialization.preserved_float16 = caps.preserved_float16;
        specialization.denorm_flush_32 = caps.denorm_flush_32;
        specialization.fault_capture = self.native_fault_source == Some(identity);
        if specialization.fault_capture {
            if !matches!(info.stage, n::Stage::Compute | n::Stage::Fragment) {
                return Err(Error::Unsupported(
                    "selected native scalar capture requires a compute or fragment source".into(),
                ));
            }
            if info.stage == n::Stage::Fragment && !self.gpu.fragment_stores_and_atomics_supported()
            {
                return Err(Error::Unsupported(
                    "selected fragment scalar capture requires enabled fragmentStoresAndAtomics"
                        .into(),
                ));
            }
        }
        let capture_scalars = specialization.fault_capture;
        timing.advance("image-plan");
        let image_plan = self.native_image_plan(runtime, source, &analysis)?;
        specialization.images = image_plan.specializations.clone();
        specialization.samplers = image_plan.samplers.clone();
        timing.advance("artifact-lookup-compile");
        if !self
            .native_products
            .contains(identity, &specialization, &image_plan.declarations)
        {
            // Every installed compute product passed this exact request boundary.
            // Warm hits need neither re-encoding nor hashing the retained recipe.
            if info.stage == n::Stage::Compute {
                self.native_compute_recipes
                    .record(identity, &specialization)?;
            }
            self.native_compiler
                .remember_live_request(source, &specialization)
                .map_err(|error| {
                    Error::Unsupported(format!("native request persistence: {error}"))
                        .context(format!("original native source={identity:02x?}"))
                })?;
            if super::world_preparation::live_compilation_is_local()
                && self
                    .native_compiler
                    .load_prepared(source, &specialization)
                    .map_err(|error| {
                        Error::Unsupported(format!("native prepared artifact: {error}"))
                            .context(format!("original native source={identity:02x?}"))
                    })?
                    .is_none()
            {
                self.reclaim_cold_headroom(
                    runtime,
                    platform::memory::CompilationPermit::cold_headroom(n::cold_source_bytes(
                        source,
                    )),
                )?;
            }
        }
        let compiler = &mut self.native_compiler;
        let cold_compiler = &mut self.native_cold_compiler;
        let product = self.native_products.get(
            identity,
            &analysis,
            specialization,
            image_plan.declarations.clone(),
            caps,
            |specialization| {
                super::world_preparation::compile_live(
                    cold_compiler,
                    compiler,
                    source,
                    specialization,
                    runtime.compiler_cancellation(),
                )
                .map_err(|error| {
                    Error::Unsupported(format!("native Ampere compilation: {error}"))
                        .context(images::compile_failure_facts(specialization))
                        .context(format!("original native source={identity:02x?}"))
                })
                .and_then(|product| match product {
                    super::world_preparation::LiveProduct::Ready(artifact) => Ok(artifact),
                    super::world_preparation::LiveProduct::Pending(ready) => {
                        Err(Error::NativeCompilationPending(ready))
                    }
                })
            },
        )?;
        let artifact = &product.artifact;
        timing.advance("constant-banks");
        let stage = info.stage.nvn_index();
        let mut uses = Vec::new();
        let mut diagnostic_constants =
            crate::native::frame_dump::physical::Constants::new(runtime, identity);
        let mut fault_context = storage_fault::NativeContext::new(
            runtime,
            serial,
            info,
            &self.ubos[stage][..usize::from(info.driver.uniform_buffers)],
            &self.ssbos[stage][..usize::from(info.driver.storage_buffers)],
            self.producer_fact(runtime),
        );
        let mut root = n::RootState::default();
        if matches!(info.stage, n::Stage::Task | n::Stage::Mesh) {
            root.first_mesh_group = self.graphics.native_mesh_first();
        }
        if info.stage == n::Stage::Fragment {
            let (function, reference) = self.graphics.native_alpha_state();
            if !(1..=8).contains(&function) {
                return Err(Error::Argument.context("native alpha comparison function"));
            }
            root.flags = function;
            root.alpha_reference = reference;
        }
        let mut arena = vec![0; n::ROOT_WORDS * 4];
        let mut internal_banks = Vec::new();
        let mut driver = None;
        for constant in &artifact.interface.constants {
            let bank = usize::from(constant.bank);
            if bank >= n::CBUF_COUNT {
                return Err(Error::Unsupported(format!(
                    "native constant bank {bank} exceeds root ABI"
                )));
            }
            let data = match bank {
                0 => self.native_driver_for_dispatch(info, dispatch_groups)?,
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
                    );
                    continue;
                }
                2 if info.stage != n::Stage::Compute => self.native_texture_bank(stage),
                17 if stage != 2 => bytes(self.roots[stage][0]),
                3..=17 => {
                    let range = self.ubos[stage][bank - 3];
                    if range.size == 0 || range.address == 0 {
                        continue;
                    }
                    let binding = self.range_with_queued_inputs(runtime, range, transients)?;
                    root.constants[bank] = n::ConstantBank {
                        address: self.native_use(binding, false, info.stage, &mut uses)?,
                        bytes: u32::try_from(range.size).map_err(|_| Error::Argument)?,
                        flags: n::ACCESS_READ,
                    };
                    diagnostic_constants.external(
                        bank,
                        binding.0,
                        binding.1,
                        root.constants[bank].bytes,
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
            let (offset, size) = append_state(&mut arena, &data)?;
            internal_banks.push((bank, offset, size));
            if bank == 0 {
                fault_context.driver(&data);
                driver = Some((offset, size));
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
            &mut uses,
            &mut written,
            &mut spans,
            &mut diagnostic_constants,
            transients,
            &mut fault_context,
        )?;
        timing.advance("image-resources");
        let (images, image_writes) = self
            .native_image_resources(
                runtime,
                info.stage,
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
        (root.image_address, root.image_count) =
            self.native_image_map(&image_plan, info.stage, &mut uses, transients)?;
        timing.advance("span-map-normalization");
        memory::normalize_spans(&mut spans)?;
        if info.stage == n::Stage::Compute {
            diagnostic_constants.memory_prefixes(
                runtime,
                &spans,
                &[1u8, 2, 3].map(|slot| {
                    let range = self.ssbos[stage][usize::from(slot)];
                    (slot, range.address, range.size)
                }),
            )?;
        } else if artifact.interface.global_access & n::ACCESS_READ != 0 {
            diagnostic_constants.graphics_memory(runtime, serial, stage, &spans)?;
        }
        timing.advance("root-map-serialization");
        let hints = hints.resolve(&spans);
        let hint_offset = if hints.is_empty() {
            0
        } else {
            root.hint_count = u32::try_from(hints.len()).map_err(|_| Error::Argument)?;
            append_state(
                &mut arena,
                &bytes(hints.iter().flat_map(|span| span.words())),
            )?
            .0
        };
        let memory_offset = if spans.is_empty() {
            0
        } else {
            root.memory_count = u32::try_from(spans.len()).map_err(|_| Error::Argument)?;
            append_state(
                &mut arena,
                &bytes(spans.iter().flat_map(|span| span.words())),
            )?
            .0
        };
        let state_id = self.id()?;
        let mut fault_words = vec![
            0;
            n::FAULT_WORDS
                + if capture_scalars {
                    n::FAULT_CAPTURE_WORDS
                } else {
                    0
                }
        ];
        fault_words[0] = 1;
        fault_words[7] = storage_fault::NativeContext::cookie(state_id);
        let fault_offset = append_state(&mut arena, &bytes(fault_words))?.0;
        let state_size = arena.len() as u64;
        let mut address = 0;
        timing.advance("root-arena-allocation");
        self.gpu
            .create_addressed_snapshot_buffer(state_id, state_size, |base| {
                address = base;
                for (bank, offset, size) in internal_banks {
                    root.constants[bank] = n::ConstantBank {
                        address: base.checked_add(offset).ok_or(vk::Error::Memory)?,
                        bytes: size,
                        flags: n::ACCESS_READ,
                    };
                }
                if root.memory_count != 0 {
                    root.memory_address =
                        base.checked_add(memory_offset).ok_or(vk::Error::Memory)?;
                }
                if root.hint_count != 0 {
                    root.hint_address = base.checked_add(hint_offset).ok_or(vk::Error::Memory)?;
                }
                root.fault_address = base.checked_add(fault_offset).ok_or(vk::Error::Memory)?;
                arena[..n::ROOT_WORDS * 4].copy_from_slice(&bytes(root.words()));
                Ok(arena)
            })
            .map_err(Error::Renderer)?;
        timing.advance("root-use-fault-metadata");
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
        Ok(Prepared {
            product,
            root,
            state_specialization,
            state: state_id,
            uses,
            images,
            written,
            image_writes,
            fault: storage_fault::native_check(
                state_id,
                fault_offset,
                portable_stage(info.stage),
                source.identity(),
                fault_context,
                capture_scalars,
            ),
            driver,
            diagnostic_constants,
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
