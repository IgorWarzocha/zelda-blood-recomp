//! Shipped program groups supply native shader subsets, not guessed full PSOs.
use super::{Error, Executor, interface};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};
use vk::graphics::{self as g, api as v};

fn flags(stage: shader::Stage) -> Result<v::ShaderStageFlags, Error> {
    match stage {
        shader::Stage::Vertex => Ok(v::ShaderStageFlags::VERTEX),
        shader::Stage::Task => Ok(v::ShaderStageFlags::TASK_EXT),
        shader::Stage::Mesh => Ok(v::ShaderStageFlags::MESH_EXT),
        shader::Stage::Fragment => Ok(v::ShaderStageFlags::FRAGMENT),
        _ => Err(Error::Unsupported(
            "archive pre-raster stage unsupported".into(),
        )),
    }
}
fn bindings(shaders: &[shader::TranslatedShader]) -> Result<Vec<g::ShaderResourceBinding>, Error> {
    let mask = shaders
        .iter()
        .try_fold(v::ShaderStageFlags::empty(), |mask, s| {
            Ok::<_, Error>(mask | flags(s.stage)?)
        })?;
    let mut out = vec![g::ShaderResourceBinding {
        binding: 0,
        kind: v::DescriptorType::UNIFORM_BUFFER,
        stages: mask,
    }];
    for shader in shaders {
        let stages = flags(shader.stage)?;
        for (resources, kind) in [
            (&shader.uniform_buffers, v::DescriptorType::UNIFORM_BUFFER),
            (&shader.storage_buffers, v::DescriptorType::STORAGE_BUFFER),
            (&shader.textures, v::DescriptorType::COMBINED_IMAGE_SAMPLER),
            (&shader.images, v::DescriptorType::STORAGE_IMAGE),
        ] {
            for resource in resources {
                if resource.set != 0 || resource.binding == 0 || resource.sampler_type & 0xff == 2 {
                    return Err(Error::Unsupported(
                        "archive shader-part resource mapping unsupported".into(),
                    ));
                }
                let kind = if resource.separate && kind == v::DescriptorType::COMBINED_IMAGE_SAMPLER
                {
                    v::DescriptorType::SAMPLED_IMAGE
                } else {
                    kind
                };
                // No runtime array count is asserted here. Heap mappings carry
                // binding/type/stride; actual draws validate exact counts.
                out.push(g::ShaderResourceBinding {
                    binding: resource.binding.into(),
                    kind,
                    stages,
                });
            }
        }
    }
    Ok(out)
}

fn requires_palette(words: &[u32]) -> bool {
    let mut at = 5;
    while at < words.len() {
        let n = (words[at] >> 16) as usize;
        if n == 0 || at + n > words.len() {
            return true;
        }
        if words[at] & 0xffff == 71
            && n == 4
            && words[at + 2] == 1
            && words[at + 3]
                .checked_sub(0x5652_0000)
                .is_some_and(|i| i < 16)
        {
            return true;
        }
        at += n;
    }
    false
}

impl Executor {
    pub(in crate::native::replay) fn prepare_archive_graphics(
        &mut self,
        root: &Path,
        artifacts: &[shader::ArchiveSourceArtifact],
    ) -> Result<(), Error> {
        if !self.gpu.graphics_shader_parts_supported() {
            eprintln!(
                "nvn: archive native graphics libraries inactive (capability/correctness gate); source admission, archive native compute and actual complete captured PSO preparation remain enabled; whole-world graphics-native preparation NOT established"
            );
            return Ok(());
        }
        let inventory = shader::archive::SourceInventory::load(root)
            .map_err(|e| Error::Unsupported(format!("archive graphics inventory: {}", e.0)))?;
        let mut admitted = HashMap::new();
        for artifact in artifacts {
            if let Some(previous) =
                admitted.insert((artifact.stage as u32, artifact.source), *artifact)
            {
                if previous != *artifact {
                    return Err(Error::Unsupported(
                        "conflicting archive shader-part admissions".into(),
                    ));
                }
            }
        }
        let total = inventory.programs.len();
        let before = self.gpu.graphics_shader_part_count();
        let mut seen = HashSet::new();
        let mut jobs = Vec::new();
        let mut bytes = 0usize;
        let mut queued = 0;
        let mut fragment_queued = 0;
        let mut source_deferred = 0;
        let mut mapping_deferred = 0;
        let mut interface_deferred = 0;
        let mut interface_unsupported = 0;
        let mut stage_unsupported = 0;
        let mut palette_deferred = 0;
        for (index, program) in inventory.programs.iter().enumerate() {
            if index % 256 == 0 {
                self.preparation_progress("ARCHIVE GRAPHICS GROUPS", index, total)?;
            }
            let pre: Vec<_> = program
                .stages
                .iter()
                .filter(|s| !matches!(s.stage, shader::Stage::Fragment | shader::Stage::Compute))
                .collect();
            if pre.is_empty() {
                continue;
            }
            let vertex = pre.iter().any(|s| s.stage == shader::Stage::Vertex);
            let mesh = pre.iter().any(|s| s.stage == shader::Stage::Mesh);
            let task = pre.iter().any(|s| s.stage == shader::Stage::Task);
            if !(vertex && pre.len() == 1 || mesh && pre.len() == 1 + usize::from(task))
                || mesh && !self.gpu.supports_mesh()
                || task && !self.gpu.supports_task()
            {
                stage_unsupported += 1;
                continue;
            }
            let Some(sources) = pre
                .iter()
                .map(|s| admitted.get(&(s.stage as u32, s.source)).copied())
                .collect::<Option<Vec<_>>>()
            else {
                source_deferred += 1;
                continue;
            };
            let fragment = if vertex {
                program
                    .stages
                    .iter()
                    .find(|s| s.stage == shader::Stage::Fragment)
                    .and_then(|s| admitted.get(&(s.stage as u32, s.source)))
                    .copied()
            } else {
                None
            };
            let mut identity: Vec<_> = sources.iter().map(|s| (s.stage as u32, s.source)).collect();
            identity.sort_unstable();
            if let Some(fragment) = fragment {
                identity.push((fragment.stage as u32, fragment.source));
            }
            if !seen.insert(identity) {
                continue;
            }
            let mut shaders = sources
                .iter()
                .map(|s| self.shaders.cached_archive_shader(s).map_err(Error::Shader))
                .collect::<Result<Vec<_>, _>>()?;
            if shaders.iter().any(|s| requires_palette(&s.spirv)) {
                // A mutable NVN palette is not a source fact. Build this native
                // specialization from an exact captured recipe or a real draw.
                palette_deferred += 1;
                continue;
            }
            if vertex {
                if let Some(fragment) = fragment {
                    let fragment = self
                        .shaders
                        .cached_archive_shader(&fragment)
                        .map_err(Error::Shader)?;
                    let missing = match interface::missing(&shaders[0], &fragment) {
                        Ok(missing) => missing,
                        Err(_) => {
                            interface_unsupported += 1;
                            continue;
                        }
                    };
                    shaders[0].spirv =
                        interface::lower(&shaders[0].spirv, missing, &fragment.inputs)?;
                } else {
                    interface_deferred += 1;
                }
            }
            let bindings = match bindings(&shaders) {
                Ok(bindings) => bindings,
                Err(Error::Unsupported(_)) => {
                    mapping_deferred += 1;
                    continue;
                }
                Err(e) => return Err(e),
            };
            let size = shaders
                .iter()
                .try_fold(0usize, |total, s| {
                    total.checked_add(s.spirv.len().checked_mul(4)?)
                })
                .ok_or(Error::Argument)?;
            if !jobs.is_empty()
                && (jobs.len() >= 8 || bytes.saturating_add(size) > 64 * 1024 * 1024)
            {
                self.compile_archive_shader_parts(&jobs)?;
                jobs.clear();
                bytes = 0;
            }
            jobs.push(g::GraphicsShaderPreparation {
                part: g::GraphicsShaderPart::PreRaster,
                bindings,
                stages: shaders
                    .into_iter()
                    .map(|s| {
                        Ok(g::PreparationShaderStage {
                            stage: flags(s.stage)?,
                            spirv: s.spirv,
                        })
                    })
                    .collect::<Result<_, Error>>()?,
            });
            bytes = bytes.checked_add(size).ok_or(Error::Argument)?;
            queued += 1;
        }
        // Strictly admitted fragment sources already prove their typed shader
        // interface. Attachment formats/blend belong to the output subset and
        // are deliberately not invented merely to compile their native code.
        let mut fragments = HashSet::new();
        for artifact in artifacts
            .iter()
            .filter(|s| s.stage == shader::Stage::Fragment)
        {
            if !fragments.insert(artifact.source) {
                continue;
            }
            let shader = self
                .shaders
                .cached_archive_shader(artifact)
                .map_err(Error::Shader)?;
            let bindings = match bindings(std::slice::from_ref(&shader)) {
                Ok(bindings) => bindings,
                Err(Error::Unsupported(_)) => {
                    mapping_deferred += 1;
                    continue;
                }
                Err(e) => return Err(e),
            };
            let size = shader.spirv.len().checked_mul(4).ok_or(Error::Argument)?;
            if !jobs.is_empty()
                && (jobs.len() >= 8 || bytes.saturating_add(size) > 64 * 1024 * 1024)
            {
                self.compile_archive_shader_parts(&jobs)?;
                jobs.clear();
                bytes = 0;
            }
            jobs.push(g::GraphicsShaderPreparation {
                part: g::GraphicsShaderPart::Fragment,
                bindings,
                stages: vec![g::PreparationShaderStage {
                    stage: v::ShaderStageFlags::FRAGMENT,
                    spirv: shader.spirv,
                }],
            });
            bytes = bytes.checked_add(size).ok_or(Error::Argument)?;
            fragment_queued += 1;
        }
        if !jobs.is_empty() {
            self.compile_archive_shader_parts(&jobs)?;
        }
        self.preparation_progress("ARCHIVE GRAPHICS GROUPS", total, total)?;
        eprintln!(
            "nvn: archive graphics native parts COMPLETE shipped_programs={total} unique_pre_raster_jobs={queued} unique_fragment_jobs={fragment_queued} new_native_libraries={} source_deferred={source_deferred} mapping_deferred={mapping_deferred} interface_deferred={interface_deferred} interface_unsupported={interface_unsupported} stage_unsupported={stage_unsupported} palette_deferred={palette_deferred}; actual native shader subsets retained, not complete PSOs; unknown fragment interfaces may require a later native variant, target/output state links at real use",
            self.gpu.graphics_shader_part_count() - before
        );
        Ok(())
    }
    fn compile_archive_shader_parts(
        &mut self,
        jobs: &[g::GraphicsShaderPreparation],
    ) -> Result<(), Error> {
        self.shaders.finish_preparation();
        let screen = &mut self.preparation;
        let mut error = None;
        let result = self
            .gpu
            .prepare_graphics_shader_parts(jobs, |gpu, ready, total| {
                if let Some(screen) = screen.as_mut() {
                    if let Err(failure) = screen.show(gpu, "NATIVE SHADER PARTS", ready, total) {
                        error = Some(failure);
                        return false;
                    }
                }
                true
            });
        if let Some(error) = error {
            return Err(error);
        }
        result.map_err(Error::Renderer)
    }
}
