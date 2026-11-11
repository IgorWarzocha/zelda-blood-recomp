use super::{
    Error, Executor, Runtime,
    shaders::{Shaders, Stage, declarations},
    state::Snapshot,
    vertex,
};
use vk::graphics::{self as g, api as v};

fn source(
    runtime: &Runtime,
    state: &Snapshot,
    slot: usize,
) -> Result<Option<(Vec<u8>, Vec<u8>)>, Error> {
    let Some(serial) = state.programs[slot] else {
        return Ok(None);
    };
    let program = runtime.programs.get(&serial).ok_or(Error::Object(serial))?;
    let stage = program
        .stages
        .iter()
        .find(|s| super::super::descriptors::nvn_stage(s.stage) == slot)
        .ok_or(Error::Object(serial))?;
    Ok(Some((stage.control.clone(), stage.code.clone())))
}
impl Executor {
    pub(super) fn graphics_mesh_shaders(
        &mut self,
        runtime: &Runtime,
        state: &Snapshot,
        targets: &[v::Format],
    ) -> Result<Shaders, Error> {
        self.begin_bindless_command();
        let mut issues = super::super::preflight::Issues::default();
        if !(1..=2).contains(&state.geometry_mode) {
            issues.push("NVN mesh draw requires geometry mode 1 or 2");
        }
        if !self.gpu.supports_mesh() {
            issues.push("Vulkan meshShader feature");
        }
        if (state.color >> 12) & 15 != 8 {
            issues.push("NVN mesh fixed-function alpha test");
        }
        let task = if state.geometry_mode == 1 {
            issues
                .check("stage=Task source", source(runtime, state, 6))
                .flatten()
        } else {
            None
        };
        if task.is_some() && !self.gpu.supports_task() {
            issues.push("Vulkan taskShader feature");
        }
        let mesh_source = issues.check(
            "stage=Mesh source",
            source(runtime, state, 7).and_then(|s| {
                s.ok_or_else(|| Error::Unsupported("NVN mesh draw without bound mesh stage".into()))
            }),
        );
        let mesh_source = mesh_source.and_then(|(control, code)| {
            issues
                .check(
                    "stage=Mesh control",
                    shader::ampere::pair_mesh(&control, task.as_ref().map(|s| s.0.as_slice()))
                        .map_err(Error::Ampere),
                )
                .map(|control| (control, code))
        });
        let fragment = issues
            .check("stage=Fragment source", source(runtime, state, 1))
            .flatten();
        // Preserve the current command's driver-bank context for pure resource
        // resolution below, just as for the subsequent descriptor upload.
        self.graphics.mesh_initial_stage = if task.is_some() { 6 } else { 7 };
        let sources = [
            (6, shader::Stage::Task, v::ShaderStageFlags::TASK_EXT, task),
            (
                7,
                shader::Stage::Mesh,
                v::ShaderStageFlags::MESH_EXT,
                mesh_source,
            ),
            (
                1,
                shader::Stage::Fragment,
                v::ShaderStageFlags::FRAGMENT,
                fragment,
            ),
        ];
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
        for (slot, kind, flags, source) in sources {
            let Some((control, code)) = source else {
                continue;
            };
            let mut answers = shader::Answers::default();
            let context = format!("stage={kind:?}");
            if issues
                .check(&context, self.texture_answers(runtime, &mut answers, slot))
                .is_none()
            {
                continue;
            }
            for (answer, &format) in answers.frag_out_type.iter_mut().zip(targets) {
                *answer = vertex::scalar(format);
            }
            pending.push((kind, flags, control, code, answers, context));
        }
        // Pairing/control/answers above are the actual command's data. Queue
        // task, mesh and fragment together; never speculate about future draws.
        let requests = pending
            .iter()
            .map(
                |(kind, _, control, code, answers, _)| shader::ShaderRequest {
                    stage: *kind,
                    control,
                    code,
                    c1: &[],
                    answers,
                },
            )
            .collect::<Vec<_>>();
        let resolved = issues
            .check(
                "mesh shader batch",
                self.shaders.get_many(&requests).map_err(Error::Shader),
            )
            .unwrap_or_default();
        for ((kind, flags, control, code, _, context), shader) in pending.into_iter().zip(resolved)
        {
            if kind == shader::Stage::Fragment {
                issues.check(&context, self.device_fragment_origin(&shader.spirv));
            }
            self.preflight_resources(runtime, &shader, &control, &code, &mut issues);
            if kind == shader::Stage::Mesh {
                if let Some(metadata) = issues.check(
                    &context,
                    shader.mesh.ok_or_else(|| {
                        Error::Unsupported("mesh shader has no mesh reflection".into())
                    }),
                ) {
                    if (metadata.task_threads != 0)
                        != (state.geometry_mode == 1 && state.programs[6].is_some())
                    {
                        issues.push("NVN task/mesh payload context mismatch");
                    }
                }
            }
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
                shader: shader.into(),
                control: control.into(),
                code: code.into(),
                binding_offset: offset,
                native_counts,
            });
            offset = next;
        }
        issues.finish()?;
        Ok(out)
    }
}
