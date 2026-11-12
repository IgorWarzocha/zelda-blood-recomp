//! Typed native descriptor directories: texture and sampler IDs stay separate.
use super::*;
use crate::native::descriptor_slot::Value;
use crate::record::{AttachedTexture, DescriptorPoolRef};

mod directories;
mod resources;
mod types;
pub(in crate::native::replay) use directories::Directories;
use types::{add, consumes_sampler, dimension, dimension_matches, immediate_bank, texel_swizzle};

pub(super) fn compile_failure_facts(spec: &n::Specialization) -> String {
    use std::fmt::Write;
    let mut facts =
        String::from("immutable native image/sampler specialization at compilation failure:\n");
    for image in spec.images.iter().take(255) {
        let kept = image.instructions.len().min(16);
        let _ = writeln!(
            facts,
            "binding={} count={} kind={:?} shape={:?} component={:?} arrayed={} multisampled={} physical_depth={} format={:#x} access={:#x} swizzle={:?} instructions={:x?} omitted_instructions={}",
            image.binding,
            image.count,
            image.kind,
            image.shape,
            image.component,
            image.arrayed,
            image.multisampled,
            image.depth,
            image.format,
            image.access,
            image.texel_swizzle,
            &image.instructions[..kept],
            image.instructions.len() - kept
        );
    }
    for sampler in spec.samplers.iter().take(8) {
        let kept = sampler.address_modes.len().min(16);
        let _ = writeln!(
            facts,
            "sampler_binding={} count={} address_modes={:?} omitted_address_modes={}",
            sampler.binding,
            sampler.count,
            &sampler.address_modes[..kept],
            sampler.address_modes.len() - kept
        );
    }
    let _ = write!(
        facts,
        "image_groups={} omitted_image_groups={} sampler_groups={} omitted_samplers={}; declared typed facts, not proof of an executed descriptor selection",
        spec.images.len(),
        spec.images.len().saturating_sub(255),
        spec.samplers.len(),
        spec.samplers.len().saturating_sub(8)
    );
    facts
}

pub(super) struct Plan {
    pub specializations: Vec<n::ImageBinding>,
    pub samplers: Vec<n::SamplerBinding>,
    entries: Vec<Vec<(u32, Option<AttachedTexture>)>>,
    sampler_entries: Vec<(u32, Option<[u8; 44]>)>,
}

impl Executor {
    fn native_constant_word(
        &self,
        source: &n::Source,
        info: n::ProgramInfo,
        bank: u8,
        byte: u32,
    ) -> Result<u32, Error> {
        let stage = info.stage.nvn_index();
        let at = byte as usize;
        if bank == 1 {
            let offset = info.constants_offset as usize;
            let end = offset
                .checked_add(info.constants_bytes as usize)
                .ok_or(Error::Argument)?;
            let at = offset.checked_add(at).ok_or(Error::Argument)?;
            let data = source
                .code()
                .get(..end)
                .and_then(|data| data.get(at..at + 4))
                .ok_or(Error::Argument)?;
            return Ok(u32::from_le_bytes(data.try_into().unwrap()));
        }
        let data = match bank {
            0 => self.native_driver(info)?,
            2 if info.stage != n::Stage::Compute => self.native_texture_bank(stage),
            17 if stage != 2 => bytes(self.roots[stage][0]),
            _ => {
                return Err(Error::Unsupported(format!(
                    "native image handle bank {bank}"
                )));
            }
        };
        Ok(u32::from_le_bytes(
            data.get(at..at + 4)
                .ok_or(Error::Argument)?
                .try_into()
                .unwrap(),
        ))
    }

    pub(super) fn native_image_plan(
        &mut self,
        runtime: &Runtime,
        source: &n::Source,
        analysis: &n::Analysis,
    ) -> Result<Plan, Error> {
        let mut plan = Plan {
            specializations: Vec::new(),
            samplers: Vec::new(),
            entries: Vec::new(),
            sampler_entries: Vec::new(),
        };
        if analysis.images.is_empty() {
            return Ok(plan);
        }
        let Some(pool) = self.images.texture_pool else {
            return Ok(plan);
        };
        let mut sampler_ids = std::collections::BTreeSet::new();
        let mut dynamic_sampler = false;
        let mut texture_directory = None;
        let mut mapped_textures = std::collections::HashMap::new();
        let mut null_sampler = false;
        for usage in &analysis.images {
            let mut static_sampler = None;
            let mut dynamic = false;
            let handles: Vec<u32> = match usage.handle {
                n::ImageHandle::Constant { bank, byte }
                    if immediate_bank(analysis.program, bank, byte) =>
                {
                    let handle = self.native_constant_word(source, analysis.program, bank, byte)?;
                    static_sampler = Some(handle >> 20);
                    vec![handle & 0xfffff]
                }
                n::ImageHandle::Register { .. } | n::ImageHandle::Constant { .. } => {
                    dynamic = true;
                    if texture_directory.is_none() {
                        texture_directory = Some(self.native_directories.resolve(runtime, pool)?);
                    }
                    texture_directory
                        .as_ref()
                        .unwrap()
                        .iter()
                        .filter_map(|&(id, value)| matches!(value, Value::Texture(_)).then_some(id))
                        .collect()
                }
            };
            for handle in handles {
                if handle >= pool.count {
                    continue;
                }
                let attached = runtime.texture_descriptor(pool, handle)?;
                let Some(attached) = attached else {
                    // Only an explicitly zero handle and genuinely empty TIC
                    // denote NVN's null texture; no missing nonzero substitute.
                    if handle != 0
                        || usage.kind != n::ImageKind::Sampled
                        || static_sampler != Some(0)
                    {
                        continue;
                    }
                    let key = runtime.descriptor_key(pool, 0)?;
                    if runtime.descriptors.contains_key(&key)
                        || runtime
                            .gpu_read(pool.addr.value(), 32)?
                            .iter()
                            .any(|&b| b != 0)
                        || !self.gpu.null_image_descriptor_supported()
                    {
                        continue;
                    }
                    let (shape, arrayed) = dimension(usage.dimension)?;
                    add(
                        &mut plan,
                        analysis.program.stage,
                        n::ImageBinding {
                            binding: 0,
                            count: 0,
                            kind: usage.kind,
                            shape,
                            component: n::Scalar::Float,
                            arrayed,
                            multisampled: false,
                            depth: false,
                            format: 0,
                            access: usage.access,
                            instructions: vec![usage.instruction],
                            texel_swizzle: [2, 3, 4, 5],
                        },
                        handle,
                        None,
                    )?;
                    if consumes_sampler(usage.opcode) {
                        null_sampler = true;
                        if let Some(id) = static_sampler {
                            sampler_ids.insert(id);
                        }
                        dynamic_sampler |= dynamic;
                    }
                    continue;
                };
                let texture = runtime
                    .textures
                    .get(&attached.serial.value())
                    .ok_or(Error::Object(attached.serial.value()))?;
                let target = attached
                    .view
                    .filter(|view| view.set_target)
                    .map_or(texture.desc.target, |view| u32::from(view.target));
                let (shape, arrayed, multisampled) = match target {
                    0 => (n::ImageShape::D1, false, false),
                    3 => (n::ImageShape::D1, true, false),
                    10 => (n::ImageShape::Buffer, false, false),
                    1 | 7 => (n::ImageShape::D2, false, false),
                    4 => (n::ImageShape::D2, true, false),
                    5 => (n::ImageShape::D2, false, true),
                    6 => (n::ImageShape::D2, true, true),
                    2 => (n::ImageShape::D3, false, false),
                    8 => (n::ImageShape::Cube, false, false),
                    9 => (n::ImageShape::Cube, true, false),
                    _ => return Err(Error::Unsupported(format!("native image target {target}"))),
                };
                if !dimension_matches(usage, shape, arrayed)? {
                    continue;
                }
                // Registrations keep semantic texture definitions alive, not
                // retired pool mappings. A dynamic handle can select another
                // entry; leave this unavailable one absent from the GPU map.
                let mapped = if let Some(&mapped) = mapped_textures.get(&attached.serial.value()) {
                    mapped
                } else {
                    let size = crate::native::texture_layout::layout(&texture.desc)
                        .map_err(|error| {
                            Error::Unsupported(format!("native image layout: {error:?}"))
                        })?
                        .size;
                    let mapped = match runtime.gpu_spans(texture.storage, size) {
                        Ok(_) => true,
                        Err(error) if unavailable_memory(&error) => false,
                        Err(error) => return Err(error),
                    };
                    mapped_textures.insert(attached.serial.value(), mapped);
                    mapped
                };
                if !mapped {
                    continue;
                }
                let format = attached
                    .view
                    .filter(|view| view.set_format)
                    .map_or(texture.desc.format, |view| u32::from(view.format));
                let info = crate::native::texture_layout::format_info(format).map_err(|error| {
                    Error::Unsupported(format!("native image format {error:?}"))
                })?;
                let stencil = attached.view.is_some_and(|view| {
                    view.set_depth_stencil_mode && view.depth_stencil_mode == 1
                });
                let format = if stencil {
                    v::Format::S8_UINT
                } else {
                    info.format
                };
                let component = match super::super::answers::sampled_class(format) {
                    shader::TEX_SAMPLE_UINT => n::Scalar::Uint,
                    shader::TEX_SAMPLE_SINT => n::Scalar::Sint,
                    _ => n::Scalar::Float,
                };
                let texel_swizzle = if shape == n::ImageShape::Buffer {
                    texel_swizzle(info, texture.swizzle, attached.view)?
                } else {
                    [2, 3, 4, 5]
                };
                if usage.kind == n::ImageKind::Sampled
                    && shape != n::ImageShape::Buffer
                    && consumes_sampler(usage.opcode)
                {
                    if let Some(id) = static_sampler {
                        sampler_ids.insert(id);
                    }
                    dynamic_sampler |= dynamic;
                }
                add(
                    &mut plan,
                    analysis.program.stage,
                    n::ImageBinding {
                        binding: 0,
                        count: 0,
                        kind: usage.kind,
                        shape,
                        component,
                        arrayed,
                        multisampled,
                        depth: info.depth && !stencil,
                        format: format.as_raw() as u32,
                        access: usage.access,
                        instructions: vec![usage.instruction],
                        texel_swizzle,
                    },
                    handle,
                    Some(attached),
                )?;
            }
        }
        if dynamic_sampler || !sampler_ids.is_empty() {
            if let Some(pool) = self.images.sampler_pool {
                let ids: Vec<_> = if dynamic_sampler {
                    self.native_directories
                        .resolve(runtime, pool)?
                        .iter()
                        .filter_map(|&(id, value)| matches!(value, Value::Sampler(_)).then_some(id))
                        .collect()
                } else {
                    sampler_ids.into_iter().collect()
                };
                for id in ids {
                    if id >= pool.count {
                        continue;
                    }
                    let key = runtime.descriptor_key(pool, id)?;
                    match runtime
                        .descriptors
                        .get(&key)
                        .map(|registration| registration.value)
                    {
                        Some(crate::native::descriptor_slot::Value::Sampler(parameters)) => {
                            plan.sampler_entries.push((id, Some(parameters)))
                        }
                        _ if dynamic_sampler => (),
                        _ => (),
                    }
                }
            }
            if null_sampler && !plan.sampler_entries.iter().any(|entry| entry.0 == 0) {
                // An explicit null sampled image cannot observe sampler state.
                // Supply the real sampler Vulkan requires, not a dummy image
                // or a substitute for any missing nonzero guest descriptor.
                plan.sampler_entries.push((0, None));
            }
            if !plan.sampler_entries.is_empty() {
                plan.samplers.push(n::SamplerBinding {
                    binding: analysis.program.stage.native_index() as u32 * n::IMAGE_BINDING_STRIDE
                        + 255,
                    count: u32::try_from(plan.sampler_entries.len())
                        .map_err(|_| Error::Argument)?,
                    address_modes: plan
                        .sampler_entries
                        .iter()
                        .map(|(_, parameters)| {
                            parameters.as_ref().map_or([7; 3], |parameters| {
                                [parameters[2], parameters[3], parameters[4]]
                            })
                        })
                        .collect(),
                });
            }
        }
        Ok(plan)
    }
}
