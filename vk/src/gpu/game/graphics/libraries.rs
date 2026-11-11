//! Retained native pre-raster shader parts. Same driver caches and compiler
//! scheduler as complete pipelines; target/vertex/output state is linked later.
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
    words: Arc<[u32]>,
    bindings: Vec<(u32, vk::DescriptorType)>,
}
#[derive(Clone, Eq, PartialEq, Hash)]
struct Key {
    capture_id: Option<u64>,
    part: GraphicsShaderPart,
    stages: Vec<StageKey>,
    rates: [u32; 16],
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
    pub(super) fn pre_raster_library(
        &self,
        stages: &[heap::Stage],
        rates: [u32; 16],
        cache: &PipelineCache,
        capture_id: Option<u64>,
    ) -> Result<Arc<Library>, Error> {
        self.shader_library(
            GraphicsShaderPart::PreRaster,
            stages,
            rates,
            cache,
            capture_id,
        )
    }

    pub(super) fn shader_library(
        &self,
        part: GraphicsShaderPart,
        stages: &[heap::Stage],
        rates: [u32; 16],
        cache: &PipelineCache,
        capture_id: Option<u64>,
    ) -> Result<Arc<Library>, Error> {
        let mut stages: Vec<_> = stages
            .iter()
            .filter(|s| {
                (s.stage == vk::ShaderStageFlags::FRAGMENT)
                    == (part == GraphicsShaderPart::Fragment)
            })
            .map(|s| StageKey {
                stage: s.stage,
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
                mask == vk::ShaderStageFlags::VERTEX
                    || mask == vk::ShaderStageFlags::MESH_EXT
                    || mask == (vk::ShaderStageFlags::TASK_EXT | vk::ShaderStageFlags::MESH_EXT)
            }
        };
        if !valid || stages.len() != mask.as_raw().count_ones() as usize {
            return Err(Error::Unsupported);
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
        };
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

    fn compile_shader_part(&self, key: &Key, cache: &PipelineCache) -> Result<Arc<Library>, Error> {
        let native = self
            .logical
            .native_graphics
            .as_ref()
            .ok_or(Error::Unsupported)?;
        let device = &self.logical.device;
        let started = std::time::Instant::now();
        let mut modules = Vec::new();
        let result = (|| {
            for stage in &key.stages {
                if !self.logical.shader_draw_parameters
                    && super::pipeline::uses_draw_parameters(&stage.words)
                {
                    eprintln!(
                        "vk.shader_part_failure: DrawParameters requires enabled shaderDrawParameters"
                    );
                    return Err(Error::Unsupported);
                }
                modules.push(
                    unsafe {
                        device.create_shader_module(
                            &vk::ShaderModuleCreateInfo::default().code(&stage.words),
                            None,
                        )
                    }
                    .map_err(|_| Error::Shader)?,
                );
            }
            let mappings: Vec<Vec<_>> = key
                .stages
                .iter()
                .map(|s| {
                    s.bindings
                        .iter()
                        .map(|&(binding, kind)| {
                            descriptor_heap::Mapping::indirect(
                                binding,
                                kind,
                                heap::push_offset(s.stage)?,
                                &native.heap.properties,
                            )
                        })
                        .collect()
                })
                .collect::<Result<_, _>>()?;
            let mut mapping_infos: Vec<_> = mappings
                .iter()
                .map(|m| descriptor_heap::MappingInfo::new(m))
                .collect();
            let entries: Vec<_> = (0..16)
                .map(|i| vk::SpecializationMapEntry {
                    constant_id: 0x5652_0000 + i,
                    offset: i * 4,
                    size: 4,
                })
                .collect();
            let data: Vec<_> = key.rates.iter().flat_map(|v| v.to_ne_bytes()).collect();
            let specialization = vk::SpecializationInfo::default()
                .map_entries(&entries)
                .data(&data);
            let stages: Vec<_> = key
                .stages
                .iter()
                .zip(&modules)
                .zip(mapping_infos.iter_mut())
                .map(|((s, &module), mapping)| {
                    vk::PipelineShaderStageCreateInfo::default()
                        .stage(s.stage)
                        .module(module)
                        .name(c"main")
                        .specialization_info(&specialization)
                        .push_next(mapping)
                })
                .collect();
            let fragment = key.part == GraphicsShaderPart::Fragment;
            let dynamic_states = if fragment {
                native.fragment_states()
            } else {
                native.raster_states()
            };
            let dynamic =
                vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&dynamic_states);
            let mut clip = vk::PipelineViewportDepthClipControlCreateInfoEXT::default();
            let viewport = vk::PipelineViewportStateCreateInfo::default()
                .viewport_count(1)
                .scissor_count(1)
                .push_next(&mut clip);
            let mut provoking =
                vk::PipelineRasterizationProvokingVertexStateCreateInfoEXT::default();
            let raster = vk::PipelineRasterizationStateCreateInfo::default()
                .line_width(1.0)
                .push_next(&mut provoking);
            let mut library =
                vk::GraphicsPipelineLibraryCreateInfoEXT::default().flags(if fragment {
                    vk::GraphicsPipelineLibraryFlagsEXT::FRAGMENT_SHADER
                } else {
                    vk::GraphicsPipelineLibraryFlagsEXT::PRE_RASTERIZATION_SHADERS
                });
            let mut rendering = vk::PipelineRenderingCreateInfo::default();
            let depth = vk::PipelineDepthStencilStateCreateInfo::default();
            let multisample = vk::PipelineMultisampleStateCreateInfo::default()
                .rasterization_samples(vk::SampleCountFlags::TYPE_1);
            let mut flags = vk::PipelineCreateFlags::LIBRARY_KHR;
            if let Some((id, capture)) = key
                .capture_id
                .and_then(|id| self.logical.pipeline_capture.as_ref().map(|c| (id, c)))
            {
                flags |= capture.flags(id);
                let label = format!("pipeline-{id}-{:?}", key.part);
                for stage in &key.stages {
                    capture.words(&label, stage.stage, &stage.words)?;
                }
                capture.write(&format!("{label}-state.txt"), format!("subset={:?}\nraster={raster:?}\nviewport={viewport:?}\ndepth={depth:?}\nmultisample={multisample:?}\ndynamic={dynamic_states:?}\nrates={:?}\nflags={flags:?}\n",key.part,key.rates).as_bytes())?;
            }
            let mut rate = vk::PipelineFragmentShadingRateStateCreateInfoKHR::default()
                .fragment_size(vk::Extent2D {
                    width: 1,
                    height: 1,
                })
                .combiner_ops([vk::FragmentShadingRateCombinerOpKHR::REPLACE; 2]);
            if self.logical.shading_rate.is_some() {
                flags |= vk::PipelineCreateFlags::RENDERING_FRAGMENT_SHADING_RATE_ATTACHMENT_KHR;
            }
            if fragment && self.logical.attachment_feedback {
                flags |= vk::PipelineCreateFlags::COLOR_ATTACHMENT_FEEDBACK_LOOP_EXT
                    | vk::PipelineCreateFlags::DEPTH_STENCIL_ATTACHMENT_FEEDBACK_LOOP_EXT;
            }
            let mut flags2 = vk::PipelineCreateFlags2CreateInfoKHR::default().flags(
                vk::PipelineCreateFlags2KHR::from_raw(
                    u64::from(flags.as_raw()) | descriptor_heap::PIPELINE_FLAG,
                ),
            );
            let mut info = vk::GraphicsPipelineCreateInfo::default()
                .stages(&stages)
                // Even a pre-raster-only library must provide valid sample
                // state unless every required multisample control is dynamic
                // (VUID09039). This renderer's actual contract is single-sample.
                .multisample_state(&multisample)
                .dynamic_state(&dynamic)
                .push_next(&mut rendering)
                .push_next(&mut library)
                .push_next(&mut flags2);
            if fragment {
                info = info.depth_stencil_state(&depth);
            } else {
                info = info.viewport_state(&viewport).rasterization_state(&raster);
            }
            // Shading-rate state is shared by both shader subsets (06639),
            // including its dynamic declaration; never let FS silently use a
            // static default while pre-raster and the executable use commands.
            if self.logical.shading_rate.is_some() {
                info = info.push_next(&mut rate);
            }
            let handle = match cache.create_graphics(device, &[info]) {
                Ok(pipelines) => pipelines[0],
                Err((pipelines, result)) => {
                    for pipeline in pipelines {
                        unsafe {
                            device.destroy_pipeline(pipeline, None);
                        }
                    }
                    eprintln!(
                        "vk.shader_part_failure: {:?} native creation result={result:?}",
                        key.part
                    );
                    return Err(Error::Pipeline);
                }
            };
            if let Some((id, capture)) = key
                .capture_id
                .and_then(|id| self.logical.pipeline_capture.as_ref().map(|c| (id, c)))
            {
                if let Err(error) =
                    capture.native(device, &format!("pipeline-{id}-{:?}", key.part), handle)
                {
                    unsafe {
                        device.destroy_pipeline(handle, None);
                    }
                    return Err(error);
                }
            }
            Ok(Arc::new(Library { handle }))
        })();
        for module in modules {
            unsafe {
                device.destroy_shader_module(module, None);
            }
        }
        eprintln!(
            "vk.shader_part native-{:?} stages={} words={} elapsed_ms={} success={}; native shader subset only, not an executable PSO or frame",
            key.part,
            key.stages.len(),
            key.stages.iter().map(|s| s.words.len()).sum::<usize>(),
            started.elapsed().as_millis(),
            result.is_ok()
        );
        result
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
    /// preparation workers and VkPipelineCache seeds as complete PSO recipes.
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
