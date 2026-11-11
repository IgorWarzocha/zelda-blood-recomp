use super::{Error, Executor, Runtime, state::Snapshot, vertex};
use std::sync::Arc;
use vk::graphics::{self as g, api as v};

pub(super) struct Stage {
    pub shader: Arc<shader::TranslatedShader>,
    pub control: Arc<[u8]>,
    pub code: Arc<[u8]>,
    pub binding_offset: u32,
    pub native_counts: Vec<super::super::bindless::Count>,
}
pub(super) struct Shaders {
    pub stages: Vec<Stage>,
    pub declared: Vec<g::DescriptorBinding>,
}
pub(super) fn declarations(
    shader: &shader::TranslatedShader,
    flags: v::ShaderStageFlags,
    offset: u32,
    native_counts: &[super::super::bindless::Count],
) -> Result<Vec<g::DescriptorBinding>, Error> {
    if shader
        .textures
        .iter()
        .filter(|r| r.native_table == 1)
        .count()
        != native_counts.len()
    {
        return Err(Error::Unsupported(
            "native descriptor count facts do not match current shader tables".into(),
        ));
    }
    let mut out = Vec::new();
    for (resources, mut kind) in [
        (&shader.uniform_buffers, v::DescriptorType::UNIFORM_BUFFER),
        (&shader.storage_buffers, v::DescriptorType::STORAGE_BUFFER),
        (&shader.textures, v::DescriptorType::COMBINED_IMAGE_SAMPLER),
        (&shader.images, v::DescriptorType::STORAGE_IMAGE),
    ] {
        for resource in resources {
            if resource.set != 0 || resource.binding == 0 {
                return Err(Error::Unsupported(
                    "NVN graphics descriptor set layout".into(),
                ));
            }
            if std::ptr::eq(resources, &shader.textures) || std::ptr::eq(resources, &shader.images)
            {
                if resource.sampler_type & 0xff == 2 {
                    return Err(Error::Unsupported(
                        "NVN texel buffer graphics descriptor".into(),
                    ));
                }
                if resource.separate {
                    kind = if std::ptr::eq(resources, &shader.images) {
                        v::DescriptorType::STORAGE_IMAGE
                    } else {
                        v::DescriptorType::SAMPLED_IMAGE
                    };
                } else {
                    kind = if std::ptr::eq(resources, &shader.images) {
                        v::DescriptorType::STORAGE_IMAGE
                    } else {
                        v::DescriptorType::COMBINED_IMAGE_SAMPLER
                    };
                }
            }
            out.push(g::DescriptorBinding {
                binding: u32::from(resource.binding) + offset,
                kind,
                count: if resource.native_table == 1 {
                    let mut matching = native_counts.iter().filter(|c| c.matches(resource));
                    let fact = matching.next().ok_or_else(|| {
                        Error::Unsupported("missing native descriptor count fact".into())
                    })?;
                    if fact.count == 0 || matching.next().is_some() {
                        return Err(Error::Unsupported(
                            "invalid/ambiguous native descriptor count fact".into(),
                        ));
                    }
                    fact.count
                } else {
                    u32::from(resource.count.max(1))
                },
                stages: flags,
            });
        }
    }
    Ok(out)
}

impl Executor {
    pub(super) fn graphics_shaders(
        &mut self,
        runtime: &Runtime,
        state: &Snapshot,
        targets: &[v::Format],
    ) -> Result<Shaders, Error> {
        self.begin_bindless_command();
        let mut issues = super::super::preflight::Issues::default();
        if [2, 3, 4].into_iter().any(|i| state.programs[i].is_some()) {
            issues.push("NVN geometry/tessellation graphics stages");
        }
        if (state.color >> 12) & 15 != 8 {
            issues.push("NVN fixed-function alpha test");
        }
        let mut out = Shaders {
            stages: Vec::new(),
            declared: vec![g::DescriptorBinding {
                binding: 0,
                kind: v::DescriptorType::UNIFORM_BUFFER,
                count: 1,
                stages: v::ShaderStageFlags::empty(),
            }],
        };
        let mut offset = 0;
        let mut pending = Vec::new();
        for (index, kind, flags) in [
            (0, shader::Stage::Vertex, v::ShaderStageFlags::VERTEX),
            (1, shader::Stage::Fragment, v::ShaderStageFlags::FRAGMENT),
        ] {
            let serial = match state.programs[index] {
                Some(id) => id,
                None if index == 1
                    && (state.discard || targets.iter().all(|&f| f == v::Format::UNDEFINED)) =>
                {
                    continue;
                }
                None => {
                    issues.push(format!("NVN draw without {kind:?} stage"));
                    continue;
                }
            };
            let context = format!("stage={kind:?} program={serial:#x}");
            let Some(program) = issues.check(
                &context,
                runtime.programs.get(&serial).ok_or(Error::Object(serial)),
            ) else {
                continue;
            };
            let Some(stage_index) = issues.check(
                &context,
                program
                    .stages
                    .iter()
                    .position(|s| s.stage == kind)
                    .ok_or(Error::Object(serial)),
            ) else {
                continue;
            };
            let mut answers = shader::Answers::default();
            if issues
                .check(&context, self.texture_answers(runtime, &mut answers, index))
                .is_none()
            {
                continue;
            }
            let mut attributes_valid = true;
            for (answer, &attribute) in answers.attr_type.iter_mut().zip(&state.attributes) {
                if attribute & 255 != 0 {
                    if let Some(format) = issues.check(&context, vertex::format(attribute & 255)) {
                        *answer = format.1;
                    } else {
                        attributes_valid = false;
                    }
                }
            }
            if !attributes_valid {
                continue;
            }
            for (answer, &format) in answers.frag_out_type.iter_mut().zip(targets) {
                *answer = vertex::scalar(format);
            }
            // Catalog lookups return owned program snapshots. Retain that
            // owner through the batch rather than a reference to this local.
            pending.push((kind, flags, serial, program, stage_index, answers, context));
        }
        // Independent current VS/FS requests compile together on live misses;
        // the immutable-program/full-Answers cache still bypasses hot work.
        let requests = pending
            .iter()
            .map(|(_, _, serial, program, stage_index, answers, _)| {
                (*serial, &program.stages[*stage_index], *answers)
            })
            .collect::<Vec<_>>();
        let resolved = issues
            .check(
                "graphics shader batch",
                self.graphics_sources
                    .resolve_many(&requests, &mut self.shaders),
            )
            .unwrap_or_default();
        for ((kind, flags, _, program, stage_index, _, context), source) in
            pending.into_iter().zip(resolved)
        {
            let stage = &program.stages[stage_index];
            let shader = source.shader;
            if kind == shader::Stage::Fragment {
                issues.check(&context, self.device_fragment_origin(&shader.spirv));
            }
            self.preflight_resources(runtime, &shader, &stage.control, &stage.code, &mut issues);
            let native_counts = issues
                .check(&context, self.bindless_counts(&shader))
                .unwrap_or_default();
            let declared = issues
                .check(
                    &context,
                    declarations(&shader, flags, offset, &native_counts),
                )
                .unwrap_or_default();
            let next = declared.iter().map(|b| b.binding).max().unwrap_or(offset);
            out.declared[0].stages |= flags;
            out.declared.extend(declared);
            out.stages.push(Stage {
                shader,
                control: source.control,
                code: source.code,
                binding_offset: offset,
                native_counts,
            });
            offset = next;
        }
        if let (Some(vs), Some(fs)) = (
            out.stages
                .iter()
                .find(|s| s.shader.stage == shader::Stage::Vertex),
            out.stages
                .iter()
                .find(|s| s.shader.stage == shader::Stage::Fragment),
        ) {
            let vs = &vs.shader;
            issues.check(
                "NVN vertex/fragment interface",
                super::interface::missing(vs, &fs.shader),
            );
            if !self.gpu.supports_provoking_last() {
                if let Some(true) =
                    issues.check("fragment flat inputs", flat_input(&fs.shader.spirv))
                {
                    issues.push("NVN last provoking vertex for flat fragment inputs");
                }
            }
        }
        issues.finish()?;
        Ok(out)
    }
}

pub(super) fn remap(words: &[u32], offset: u32) -> Result<Vec<u32>, Error> {
    if words.len() < 5 || words[0] != 0x07230203 {
        return Err(Error::Argument);
    }
    let mut out = words.to_vec();
    let mut at = 5;
    while at < out.len() {
        let size = (out[at] >> 16) as usize;
        let opcode = out[at] & 0xffff;
        if size == 0 || at + size > out.len() {
            return Err(Error::Argument);
        }
        if opcode == 71 && size == 4 {
            if out[at + 2] == 33 && out[at + 3] != 0 {
                out[at + 3] = out[at + 3].checked_add(offset).ok_or(Error::Argument)?;
            }
            if out[at + 2] == 34 && out[at + 3] != 0 {
                return Err(Error::Unsupported("SPIR-V nonzero descriptor set".into()));
            }
        }
        at += size;
    }
    Ok(out)
}
fn flat_input(words: &[u32]) -> Result<bool, Error> {
    let mut at = 5;
    while at < words.len() {
        let size = (words[at] >> 16) as usize;
        if size == 0 || at + size > words.len() {
            return Err(Error::Argument);
        }
        if words[at] & 0xffff == 71 && size == 3 && words[at + 2] == 14 {
            return Ok(true);
        }
        at += size;
    }
    Ok(false)
}
