//! Retained native pre-raster shader parts. Same driver caches and compiler
//! scheduler as complete pipelines; target/vertex/output state is linked later.
mod create;
use super::{GraphicsShaderPart, heap, pipeline::GraphicsCompiler};
use crate::{
    Error,
    gpu::{descriptor_heap, pipeline_cache::PipelineCache},
};
use ash::vk;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock},
};

#[derive(Clone, Eq, PartialEq, Hash)]
struct StageKey {
    stage: vk::ShaderStageFlags,
    push_offset: u32,
    words: Arc<[u32]>,
    bindings: Vec<(u32, vk::DescriptorType)>,
}
#[derive(Clone, Eq, PartialEq, Hash)]
struct Key {
    capture_id: Option<u64>,
    part: GraphicsShaderPart,
    stages: Vec<StageKey>,
    rates: [u32; 16],
    state: State,
}

#[derive(Clone, Eq, PartialEq, Hash)]
pub(super) struct State {
    pub native_abi: bool,
    pub subgroup32: vk::ShaderStageFlags,
    pub samples: vk::SampleCountFlags,
    pub sample_shading: bool,
    pub patch_points: u32,
    pub depth: vk::Format,
    pub stencil: vk::Format,
    pub specialization: Arc<[super::super::native::NativeStageSpecialization]>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            native_abi: false,
            subgroup32: vk::ShaderStageFlags::empty(),
            samples: vk::SampleCountFlags::TYPE_1,
            sample_shading: false,
            patch_points: 0,
            depth: vk::Format::UNDEFINED,
            stencil: vk::Format::UNDEFINED,
            specialization: Arc::from([]),
        }
    }
}
type Entry = Arc<OnceLock<Result<Arc<Library>, Error>>>;

#[derive(Default)]
pub(in crate::gpu) struct Cache {
    entries: Mutex<HashMap<Key, Entry>>,
}
pub(super) struct Library {
    pub handle: vk::Pipeline,
}
impl Cache {
    pub(in crate::gpu) fn destroy(&self, device: &ash::Device) {
        // Logical device teardown has proved idle and destroyed the executable
        // pipelines first. Failed-idle teardown deliberately leaks, as before.
        for (_, entry) in self
            .entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain()
        {
            if let Some(Ok(library)) = entry.get() {
                unsafe {
                    device.destroy_pipeline(library.handle, None);
                }
            }
        }
    }
    pub(super) fn ready(&self) -> usize {
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .filter(|entry| matches!(entry.get(), Some(Ok(_))))
            .count()
    }
}
impl GraphicsCompiler {
    pub(super) fn shader_library(
        &self,
        part: GraphicsShaderPart,
        stages: &[heap::Stage],
        rates: [u32; 16],
        cache: &PipelineCache,
        capture_id: Option<u64>,
    ) -> Result<Arc<Library>, Error> {
        self.shader_library_configured(
            part,
            stages,
            rates,
            cache,
            capture_id,
            State::default(),
            false,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn shader_library_configured(
        &self,
        part: GraphicsShaderPart,
        stages: &[heap::Stage],
        rates: [u32; 16],
        cache: &PipelineCache,
        capture_id: Option<u64>,
        mut state: State,
        cache_only: bool,
    ) -> Result<Arc<Library>, Error> {
        let mut stages: Vec<_> = stages
            .iter()
            .filter(|s| {
                (s.stage == vk::ShaderStageFlags::FRAGMENT)
                    == (part == GraphicsShaderPart::Fragment)
            })
            .map(|s| StageKey {
                stage: s.stage,
                push_offset: s.push_offset,
                words: s.words.clone(),
                bindings: s.bindings.iter().map(|b| (b.local, b.kind)).collect(),
            })
            .collect();
        stages.sort_by_key(|s| s.stage.as_raw());
        let mask = stages
            .iter()
            .fold(vk::ShaderStageFlags::empty(), |flags, s| flags | s.stage);
        let valid = match part {
            GraphicsShaderPart::Fragment => mask == vk::ShaderStageFlags::FRAGMENT,
            GraphicsShaderPart::PreRaster => {
                let traditional = vk::ShaderStageFlags::VERTEX
                    | vk::ShaderStageFlags::GEOMETRY
                    | vk::ShaderStageFlags::TESSELLATION_CONTROL
                    | vk::ShaderStageFlags::TESSELLATION_EVALUATION;
                let tess = vk::ShaderStageFlags::TESSELLATION_CONTROL
                    | vk::ShaderStageFlags::TESSELLATION_EVALUATION;
                (traditional.contains(mask)
                    && mask.contains(vk::ShaderStageFlags::VERTEX)
                    && (!mask.intersects(tess) || mask.contains(tess)))
                    || mask == vk::ShaderStageFlags::MESH_EXT
                    || mask == (vk::ShaderStageFlags::TASK_EXT | vk::ShaderStageFlags::MESH_EXT)
            }
        };
        if !valid || stages.len() != mask.as_raw().count_ones() as usize {
            return Err(Error::Unsupported);
        }
        state.subgroup32 &= mask;
        state.specialization = state
            .specialization
            .iter()
            .filter(|s| mask.contains(s.stage))
            .cloned()
            .collect();
        if part == GraphicsShaderPart::Fragment {
            state.patch_points = 0;
        } else {
            state.depth = vk::Format::UNDEFINED;
            state.stencil = vk::Format::UNDEFINED;
        }
        // An unrelated palette must not miss a native part whose SPIR-V has
        // no corresponding specialization constant. Keep only actual SpecIds.
        let mut used_rates = [0; 16];
        if part == GraphicsShaderPart::PreRaster {
            for stage in &stages {
                let mut at = 5;
                while at < stage.words.len() {
                    let n = (stage.words[at] >> 16) as usize;
                    if n == 0 || at + n > stage.words.len() {
                        return Err(Error::Shader);
                    }
                    if stage.words[at] & 0xffff == 71 && n == 4 && stage.words[at + 2] == 1 {
                        if let Some(index) = stage.words[at + 3]
                            .checked_sub(0x5652_0000)
                            .filter(|&i| i < 16)
                        {
                            used_rates[index as usize] = rates[index as usize];
                        }
                    }
                    at += n;
                }
            }
        }
        let key = Key {
            capture_id,
            part,
            stages,
            rates: used_rates,
            state,
        };
        if cache_only {
            // Optional executable probes cannot wait for another library
            // compiler or initiate constituent work. Only installed parts earn
            // a probe; this policy does not change their semantic cache key.
            return self
                .logical
                .shader_libraries
                .entries
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&key)
                .and_then(|entry| entry.get())
                .cloned()
                .unwrap_or(Err(Error::PipelineCompileRequired));
        }
        let entry = self
            .logical
            .shader_libraries
            .entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(key.clone())
            .or_insert_with(|| Arc::new(OnceLock::new()))
            .clone();
        // OnceLock shares one actual native compile for repeated shader parts;
        // no driver call holds the library index lock or creates another pool.
        entry
            .get_or_init(|| self.compile_shader_part(&key, cache))
            .as_ref()
            .map(Arc::clone)
            .map_err(|e| *e)
    }
}

impl super::super::GameRenderer {
    pub fn graphics_shader_parts_supported(&self) -> bool {
        self.logical
            .native_graphics
            .as_ref()
            .is_some_and(|n| n.diagnostic_gpl)
    }

    pub fn graphics_shader_part_count(&self) -> usize {
        self.logical.shader_libraries.ready()
    }

    /// Source-backed native shader work goes through the same bounded native
    /// preparation workers and shared driver cache as complete PSO recipes.
    pub fn prepare_graphics_shader_parts(
        &mut self,
        jobs: &[super::GraphicsShaderPreparation],
        mut progress: impl FnMut(&mut Self, usize, usize) -> bool,
    ) -> Result<(), Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        if !self.graphics_shader_parts_supported() {
            return Err(Error::Unsupported);
        }
        let compiler = self.compiler();
        super::super::pipeline_preparation::run(
            self,
            "graphics-shader-parts",
            jobs.len(),
            |index| {
                (
                    !jobs[index].bindings.is_empty(),
                    jobs[index]
                        .stages
                        .iter()
                        .map(|stage| stage.spirv.len())
                        .sum(),
                )
            },
            |index, cache| {
                let job = &jobs[index];
                let stages = job
                    .stages
                    .iter()
                    .map(|s| {
                        heap::canonical(
                            s.stage,
                            &s.spirv,
                            job.bindings
                                .iter()
                                .filter(|b| b.stages.intersects(s.stage))
                                .map(|b| (b.binding, b.kind)),
                        )
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                compiler.shader_library(job.part, &stages, [0; 16], cache, None)
            },
            |owner, _, _library, ready, total| progress(owner, ready, total),
            |library, _device| drop(library),
        )
    }
}
