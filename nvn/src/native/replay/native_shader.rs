//! Original Ampere sources and queue-owned physical resource roots.
pub(super) mod compute;
pub(super) mod constants;
mod driver;
pub(super) mod images;
pub(super) mod recipes;

use super::{Error, Executor, Range, Runtime, storage_fault};
use shader::native as n;
use std::sync::Arc;
use vk::graphics::{self as g, api as v};

pub(super) struct Prepared {
    pub artifact: Arc<n::Artifact>,
    pub identity: [u8; 32],
    pub specialization: n::Specialization,
    pub root: u64,
    pub state: u64,
    pub uses: Vec<vk::NativeBufferUse>,
    pub images: Vec<g::ImageBinding>,
    pub declarations: Vec<g::DescriptorBinding>,
    pub written: Vec<(u64, u64, u64)>,
    pub image_writes: Vec<crate::record::AttachedTexture>,
    pub fault: storage_fault::Check,
    pub driver: Option<(u64, u64, u64)>,
    pub diagnostic_constants: crate::native::frame_dump::physical::Constants,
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
        specialization.fault_capture = self.native_fault_source == Some(identity);
        if specialization.fault_capture && info.stage != n::Stage::Compute {
            return Err(Error::Unsupported(
                "selected native scalar capture requires a compute source".into(),
            ));
        }
        let capture_scalars = specialization.fault_capture;
        timing.advance("image-plan");
        let image_plan = self.native_image_plan(runtime, source, &analysis)?;
        specialization.images = image_plan.specializations.clone();
        specialization.samplers = image_plan.samplers.clone();
        timing.advance("artifact-lookup-compile");
        let artifact = self
            .native_compiler
            .compile(source, &specialization)
            .map_err(|error| {
                Error::Unsupported(format!("native Ampere compilation: {error}"))
                    .context(images::compile_failure_facts(&specialization))
                    .context(format!("original native source={identity:02x?}"))
            })?;
        let required = artifact.interface.required_features;
        if (required.storage8 && !(caps.storage_buffer8 && caps.shader_int8))
            || (required.storage16 && !(caps.storage_buffer16 && caps.shader_int16))
            || (required.buffer_int64_atomics && !caps.buffer_int64_atomics)
            || (required.shared_int64_atomics && !caps.shared_int64_atomics)
            || (required.cooperative_matrix && !caps.cooperative_matrix)
            || (required.storage_image_read_without_format
                && !caps.storage_image_read_without_format)
            || (required.storage_image_write_without_format
                && !caps.storage_image_write_without_format)
        {
            return Err(Error::Unsupported(format!(
                "native Ampere artifact requires unavailable device features: {required:?}"
            )));
        }
        if artifact
            .interface
            .images
            .iter()
            .any(|image| image.multisampled && image.kind == n::ImageKind::Storage)
            && !caps.storage_image_multisample
        {
            return Err(Error::Unsupported("native Ampere requires storageImageMultisample for an actual multisampled storage binding".into()));
        }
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
                0 => self.native_driver(info)?,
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
        if artifact.interface.global_access != 0 {
            let storage_count = usize::from(info.driver.storage_buffers);
            let uniform_count = usize::from(info.driver.uniform_buffers);
            let mut ranges: Vec<_> = self.ssbos[stage][..storage_count]
                .iter()
                .chain(&self.ubos[stage][..uniform_count])
                .copied()
                .map(|range| (range, artifact.interface.global_access))
                .collect();
            ranges.extend(
                runtime
                    .queued_native_roots(serial, stage)?
                    .into_iter()
                    .filter(|root| root.captured_cpu || root.declared)
                    .map(|root| (root.range, root.access)),
            );
            for (range, access) in ranges {
                if range.address == 0 || range.size == 0 {
                    continue;
                }
                if runtime.captured_storage_failure(range)?.is_some() {
                    continue;
                }
                let mapping = match runtime.gpu_spans(range.address, range.size) {
                    Ok(mapping) => mapping,
                    Err(error) if unavailable_memory(&error) => continue,
                    Err(error) => return Err(error),
                };
                let mut guest = range.address;
                for mapping in mapping {
                    let binding = self.range_with_queued_inputs(
                        runtime,
                        Range {
                            address: guest,
                            size: mapping.size,
                        },
                        transients,
                    )?;
                    let write = access & n::ACCESS_WRITE != 0;
                    let physical = self.native_use(binding, write, info.stage, &mut uses)?;
                    diagnostic_constants.memory_source(physical, binding);
                    spans.push(n::MemorySpan {
                        guest,
                        physical,
                        bytes: binding.2,
                        access,
                    });
                    if write {
                        written.push(binding);
                    }
                    guest = guest.checked_add(mapping.size).ok_or(Error::Argument)?;
                }
            }
        }
        timing.advance("image-resources");
        let (images, declarations, image_writes, map) = self
            .native_image_resources(
                runtime,
                info.stage,
                image_plan,
                &mut uses,
                &mut written,
                &mut spans,
                artifact.interface.global_access,
                transients,
            )
            .map_err(|error| {
                error.context(format!(
                    "native image resources source={identity:02x?} stage={:?}",
                    info.stage
                ))
            })?;
        timing.advance("span-map-normalization");
        normalize_spans(&mut spans)?;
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
        let image_offset = if map.is_empty() {
            0
        } else {
            root.image_count = u32::try_from(map.len()).map_err(|_| Error::Argument)?;
            append_state(
                &mut arena,
                &bytes(map.iter().flat_map(|entry| entry.words())),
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
                if root.image_count != 0 {
                    root.image_address = base.checked_add(image_offset).ok_or(vk::Error::Memory)?;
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
        let root = address;
        let driver = driver.map(|(offset, size)| (state_id, offset, u64::from(size)));
        Ok(Prepared {
            artifact,
            specialization,
            identity: source.identity(),
            root,
            state: state_id,
            uses,
            images,
            declarations,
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

fn normalize_spans(spans: &mut Vec<n::MemorySpan>) -> Result<(), Error> {
    spans.sort_by_key(|span| span.guest);
    let mut out: Vec<n::MemorySpan> = Vec::with_capacity(spans.len());
    for span in spans.drain(..) {
        if let Some(last) = out.last_mut() {
            let end = last.guest.checked_add(last.bytes).ok_or(Error::Argument)?;
            if span.guest <= end {
                let expected = last
                    .physical
                    .checked_add(span.guest - last.guest)
                    .ok_or(Error::Argument)?;
                if expected != span.physical {
                    if span.guest == end {
                        out.push(span);
                        continue;
                    }
                    return Err(Error::Unsupported("one native operation aliases a guest interval through distinct physical owners".into()));
                }
                last.bytes = end.max(span.guest.checked_add(span.bytes).ok_or(Error::Argument)?)
                    - last.guest;
                last.access |= span.access;
                continue;
            }
        }
        out.push(span);
    }
    *spans = out;
    Ok(())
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
