//! Opt-in diagnostics of selected real PSOs; never records or submits a draw.
use super::instance::Loaded;
use crate::Error;
use ash::vk;
use std::{collections::HashSet, ffi::CStr, io::Write, path::PathBuf, sync::Mutex};

mod mapping;

pub(super) struct Request {
    directory: PathBuf,
    mapping: Option<PathBuf>,
    ids: HashSet<u64>,
    recipes: HashSet<[u8; 32]>,
}
impl Request {
    pub(super) fn from_env() -> Result<Option<Self>, Error> {
        let directory = std::env::var_os("ZELDA_NATIVE_PIPELINE_CAPTURE");
        let mapping = std::env::var_os("ZELDA_RGP_PIPELINE_MAP").map(PathBuf::from);
        let ids = std::env::var("ZELDA_NATIVE_PIPELINE_CAPTURE_IDS");
        let recipes = std::env::var("ZELDA_NATIVE_PIPELINE_CAPTURE_RECIPES");
        if directory.is_none()
            && mapping.is_none()
            && matches!(ids, Err(std::env::VarError::NotPresent))
            && matches!(recipes, Err(std::env::VarError::NotPresent))
        {
            return Ok(None);
        }
        let directory = directory
            .map(PathBuf::from)
            .or_else(|| mapping.clone())
            .ok_or(Error::Unsupported)?;
        let ids = optional_list(ids)?
            .map(|s| {
                s.split(',')
                    .map(|id| id.parse::<u64>().map_err(|_| Error::Unsupported))
                    .collect::<Result<HashSet<_>, _>>()
            })
            .transpose()?
            .unwrap_or_default();
        let recipes = optional_list(recipes)?
            .map(|s| {
                s.split(',')
                    .map(recipe_key)
                    .collect::<Result<HashSet<_>, _>>()
            })
            .transpose()?
            .unwrap_or_default();
        if (ids.len() + recipes.len() == 0 && mapping.is_none()) || ids.len() + recipes.len() > 8 {
            return Err(Error::Unsupported);
        }
        std::fs::create_dir_all(&directory).map_err(|_| Error::Memory)?;
        Ok(Some(Self {
            directory,
            mapping,
            ids,
            recipes,
        }))
    }
}
fn optional_list(value: Result<String, std::env::VarError>) -> Result<Option<String>, Error> {
    match value {
        Ok(value) => Ok(Some(value)),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(_) => Err(Error::Unsupported),
    }
}

fn recipe_key(value: &str) -> Result<[u8; 32], Error> {
    let mut key = [0; 32];
    if value.len() != 64 {
        return Err(Error::Unsupported);
    }
    for (byte, pair) in key.iter_mut().zip(value.as_bytes().chunks_exact(2)) {
        let pair = std::str::from_utf8(pair).map_err(|_| Error::Unsupported)?;
        *byte = u8::from_str_radix(pair, 16).map_err(|_| Error::Unsupported)?;
    }
    Ok(key)
}

pub(super) struct Capture {
    request: Request,
    mapping: Option<mapping::Mapping>,
    extension: ash::khr::pipeline_executable_properties::Device,
    seen: Mutex<HashSet<(u64, &'static str)>>,
    recipes_seen: Mutex<HashSet<[u8; 32]>>,
}
impl Capture {
    pub(super) fn new(
        request: Request,
        loaded: &Loaded,
        device: &ash::Device,
    ) -> Result<Self, Error> {
        eprintln!(
            "vk: real native PSO capture ids={:?} recipes={} directory={}; selected pipelines/libraries only, not timing acceptance",
            request.ids,
            request.recipes.len(),
            request.directory.display()
        );
        let mapping = request
            .mapping
            .as_deref()
            .map(mapping::Mapping::new)
            .transpose()?;
        Ok(Self {
            request,
            mapping,
            extension: ash::khr::pipeline_executable_properties::Device::new(
                loaded.instance(),
                device,
            ),
            seen: Mutex::new(HashSet::new()),
            recipes_seen: Mutex::new(HashSet::new()),
        })
    }

    pub(super) fn mapping_enabled(&self) -> bool {
        self.mapping.is_some()
    }

    pub(super) fn map_native(
        &self,
        pipeline: vk::Pipeline,
        trace_id: Option<usize>,
        recipe: &[u8; 32],
        artifacts: &[(vk::ShaderStageFlags, [u8; 32])],
    ) {
        if let Some(mapping) = &self.mapping {
            if let Err(error) = mapping.record(
                &self.extension,
                pipeline,
                trace_id,
                Some(recipe),
                artifacts,
                None,
            ) {
                eprintln!("vk.rgp_pipeline_map failed={error:?}; installed executable retained");
            }
        }
    }

    pub(super) fn map_compute(
        &self,
        pipeline: vk::Pipeline,
        source: &str,
        artifact: Option<&[u8; 32]>,
        shader: &crate::gpu::game::graphics::DeviceShaderStage<'_>,
    ) {
        let Some(mapping) = &self.mapping else { return };
        let artifacts = artifact.map(|key| (vk::ShaderStageFlags::COMPUTE, *key));
        if let Err(error) = mapping.record(
            &self.extension,
            pipeline,
            None,
            None,
            artifacts.as_slice(),
            Some(mapping::Compute { source, shader }),
        ) {
            eprintln!(
                "vk.rgp_pipeline_map source={source} failed={error:?}; installed executable retained"
            );
        }
    }

    pub(super) fn recipe_flags(&self, recipe: &[u8; 32]) -> vk::PipelineCreateFlags {
        let mut flags = vk::PipelineCreateFlags::CAPTURE_STATISTICS_KHR;
        if self.request.recipes.contains(recipe) {
            flags |= vk::PipelineCreateFlags::CAPTURE_INTERNAL_REPRESENTATIONS_KHR;
        }
        flags
    }

    pub(super) fn selected_recipe(&self, recipe: &[u8; 32]) -> bool {
        self.request.recipes.contains(recipe)
            && !self
                .recipes_seen
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains(recipe)
    }

    pub(super) fn first_recipe(&self, recipe: &[u8; 32]) -> bool {
        self.request.recipes.contains(recipe)
            && self
                .recipes_seen
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(*recipe)
    }

    pub(super) fn selected(&self, id: u64) -> bool {
        self.request.ids.contains(&id)
    }
    pub(super) fn first(&self, id: u64, kind: &'static str) -> bool {
        self.selected(id)
            && self
                .seen
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert((id, kind))
    }
    pub(super) fn flags(&self, id: u64) -> vk::PipelineCreateFlags {
        if self.selected(id) {
            vk::PipelineCreateFlags::CAPTURE_INTERNAL_REPRESENTATIONS_KHR
                | vk::PipelineCreateFlags::CAPTURE_STATISTICS_KHR
        } else {
            vk::PipelineCreateFlags::empty()
        }
    }
    pub(super) fn write(&self, name: &str, bytes: &[u8]) -> Result<(), Error> {
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(self.request.directory.join(name))
            .map_err(|e| {
                eprintln!("vk.capture {name}: {e}");
                Error::Memory
            })?;
        file.write_all(bytes).map_err(|_| Error::Memory)
    }
    pub(super) fn words(
        &self,
        label: &str,
        stage: vk::ShaderStageFlags,
        words: &[u32],
    ) -> Result<(), Error> {
        self.write(
            &format!("{label}-stage-{}.spv", stage.as_raw()),
            &words
                .iter()
                .flat_map(|w| w.to_ne_bytes())
                .collect::<Vec<_>>(),
        )
    }
    /// Captures the driver's actual executable representations, not our SPIR-V
    /// or a reconstructed shader. Queries are host-only and require no GPU wait.
    pub(super) fn native(
        &self,
        device: &ash::Device,
        label: &str,
        pipeline: vk::Pipeline,
    ) -> Result<(), Error> {
        let fp = self.extension.fp();
        let info = vk::PipelineInfoKHR::default().pipeline(pipeline);
        let mut count = 0;
        unsafe {
            (fp.get_pipeline_executable_properties_khr)(
                device.handle(),
                &info,
                &mut count,
                std::ptr::null_mut(),
            )
        }
        .result()
        .map_err(|_| Error::Pipeline)?;
        if count > 64 {
            return Err(Error::Unsupported);
        }
        let mut properties = vec![vk::PipelineExecutablePropertiesKHR::default(); count as usize];
        unsafe {
            (fp.get_pipeline_executable_properties_khr)(
                device.handle(),
                &info,
                &mut count,
                properties.as_mut_ptr(),
            )
        }
        .result()
        .map_err(|_| Error::Pipeline)?;
        let mut manifest = String::new();
        let mut remaining_bytes: usize = 64 * 1024 * 1024;
        for (index, property) in properties.iter().take(count as usize).enumerate() {
            let name = unsafe { CStr::from_ptr(property.name.as_ptr()) }.to_string_lossy();
            let description =
                unsafe { CStr::from_ptr(property.description.as_ptr()) }.to_string_lossy();
            manifest.push_str(&format!("executable={index} stages={:?} subgroup={} name={name} description={description}\n", property.stages, property.subgroup_size));
            let executable = vk::PipelineExecutableInfoKHR::default()
                .pipeline(pipeline)
                .executable_index(index as u32);
            let statistics = unsafe {
                self.extension
                    .get_pipeline_executable_statistics(&executable)
            }
            .map_err(|_| Error::Pipeline)?;
            for statistic in statistics {
                let name = unsafe { CStr::from_ptr(statistic.name.as_ptr()) }.to_string_lossy();
                let value = unsafe {
                    match statistic.format {
                        vk::PipelineExecutableStatisticFormatKHR::BOOL32 => {
                            (statistic.value.b32 != 0).to_string()
                        }
                        vk::PipelineExecutableStatisticFormatKHR::INT64 => {
                            statistic.value.i64.to_string()
                        }
                        vk::PipelineExecutableStatisticFormatKHR::UINT64 => {
                            statistic.value.u64.to_string()
                        }
                        vk::PipelineExecutableStatisticFormatKHR::FLOAT64 => {
                            statistic.value.f64.to_string()
                        }
                        _ => return Err(Error::Unsupported),
                    }
                };
                manifest.push_str(&format!("  statistic={name} value={value}\n"));
            }
            let mut count = 0;
            unsafe {
                (fp.get_pipeline_executable_internal_representations_khr)(
                    device.handle(),
                    &executable,
                    &mut count,
                    std::ptr::null_mut(),
                )
            }
            .result()
            .map_err(|_| Error::Pipeline)?;
            if count > 64 {
                return Err(Error::Unsupported);
            }
            let mut representations =
                vec![vk::PipelineExecutableInternalRepresentationKHR::default(); count as usize];
            unsafe {
                (fp.get_pipeline_executable_internal_representations_khr)(
                    device.handle(),
                    &executable,
                    &mut count,
                    representations.as_mut_ptr(),
                )
            }
            .result()
            .map_err(|_| Error::Pipeline)?;
            representations.truncate(count as usize);
            let total = representations
                .iter()
                .try_fold(0usize, |n, r| n.checked_add(r.data_size))
                .ok_or(Error::Memory)?;
            remaining_bytes = remaining_bytes
                .checked_sub(total)
                .ok_or(Error::Unsupported)?;
            let mut data: Vec<_> = representations
                .iter()
                .map(|r| vec![0u8; r.data_size])
                .collect();
            for (representation, bytes) in representations.iter_mut().zip(&mut data) {
                representation.p_data = bytes.as_mut_ptr().cast();
            }
            unsafe {
                (fp.get_pipeline_executable_internal_representations_khr)(
                    device.handle(),
                    &executable,
                    &mut count,
                    representations.as_mut_ptr(),
                )
            }
            .result()
            .map_err(|_| Error::Pipeline)?;
            for (ir, (representation, bytes)) in representations
                .iter()
                .zip(&data)
                .take(count as usize)
                .enumerate()
            {
                let name =
                    unsafe { CStr::from_ptr(representation.name.as_ptr()) }.to_string_lossy();
                let description = unsafe { CStr::from_ptr(representation.description.as_ptr()) }
                    .to_string_lossy();
                manifest.push_str(&format!(
                    "  ir={ir} name={name} description={description} text={} bytes={}\n",
                    representation.is_text, representation.data_size
                ));
                self.write(
                    &format!(
                        "{label}-executable-{index}-ir-{ir}.{}",
                        if representation.is_text != 0 {
                            "txt"
                        } else {
                            "bin"
                        }
                    ),
                    &bytes[..representation.data_size.min(bytes.len())],
                )?;
            }
        }
        self.write(&format!("{label}-executables.txt"), manifest.as_bytes())
    }
}
