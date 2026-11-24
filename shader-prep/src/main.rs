//! Offline shader preparation. Uses the live compiler store, never a GPU or guest.
#![deny(unsafe_code)]

mod discovery;
mod isolated;
mod recipes;
mod request;
mod sources;
mod stream;
mod work;

use recipes::Recipe;
use shader::native as n;
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::Arc,
};

type Error = String;

fn main() -> std::process::ExitCode {
    if let Some(status) = isolated::worker() {
        return status;
    }
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [flag] if flag == "--compiler-id" => {
            println!("{}", n::compiler_identity());
            return std::process::ExitCode::SUCCESS;
        }
        _ => {}
    }
    match request::run(&args) {
        Ok(true) => std::process::ExitCode::SUCCESS,
        Ok(false) => std::process::ExitCode::from(2),
        Err(error) => {
            eprintln!("prepare-shaders: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct CpuPreparationTarget {
    compute_subgroup_size: u32,
    dynamic_texture_offsets: bool,
    cooperative_matrix: bool,
    vulkan_memory_model: bool,
    preserved_float16: bool,
    shader_fma: n::FmaFeatures,
    denorm_flush_32: bool,
    sampled_limit: u32,
    /// Subgroup size when a compute workgroup is too large to pin to 32 lanes.
    device_subgroup_size: u32,
    /// `maxComputeWorkgroupSubgroups`. `u32::MAX` means every workgroup fits.
    max_compute_workgroup_subgroups: u32,
}

impl CpuPreparationTarget {
    fn original_specialization(self, source: &n::Source) -> Result<n::Specialization, String> {
        // Archive-eligible compute uses no typed descriptors.
        let subgroup = source
            .info()
            .map(|info| self.compute_program_subgroup(info.local_size))
            .unwrap_or(self.compute_subgroup_size);
        self.project_native(source, Default::default(), subgroup, 0)
    }

    /// Size used when a compute workgroup can be pinned to 32 lanes, otherwise
    /// the device subgroup size. `max_compute_workgroup_subgroups == u32::MAX`
    /// means every workgroup fits.
    fn compute_program_subgroup(self, local_size: [u32; 3]) -> u32 {
        self.subgroup_for(self.compute_subgroup_size, local_size)
    }

    /// `requested` is 32 when the stage is pinned. Compute, task, and mesh
    /// workgroups that do not fit use the device subgroup size instead.
    fn subgroup_for(self, requested: u32, local_size: [u32; 3]) -> u32 {
        let invocations = u64::from(local_size[0])
            .saturating_mul(u64::from(local_size[1]))
            .saturating_mul(u64::from(local_size[2]));
        let limit = 32u64.saturating_mul(u64::from(self.max_compute_workgroup_subgroups));
        if requested == 32 && invocations > limit {
            match self.device_subgroup_size {
                0 => requested,
                size => size,
            }
        } else {
            requested
        }
    }

    fn project_native(
        self,
        source: &n::Source,
        spec: n::Specialization,
        subgroup_size: u32,
        sampled_limit: u32,
    ) -> Result<n::Specialization, String> {
        n::NativeDeviceSpecialization {
            sampled_limit,
            subgroup_size,
            cooperative_matrix: self.cooperative_matrix,
            vulkan_memory_model: self.vulkan_memory_model,
            preserved_float16: self.preserved_float16,
            shader_fma: self.shader_fma,
            denorm_flush_32: self.denorm_flush_32,
            dynamic_texture_offsets: self.dynamic_texture_offsets,
        }
        .project(source, spec)
        .map_err(|e| e.to_string())
    }
}

#[derive(Debug)]
enum NativePreparationScope {
    Known {
        recipe_files: Vec<PathBuf>,
    },
    Archive,
    PreparedArchive {
        recipe_files: Vec<PathBuf>,
        graphics_keys: Vec<[u8; 32]>,
    },
}

impl NativePreparationScope {
    fn is_archive(&self) -> bool {
        !matches!(self, Self::Known { .. })
    }

    fn recipe_files(&self) -> Option<&[PathBuf]> {
        match self {
            Self::Archive => None,
            Self::Known { recipe_files } | Self::PreparedArchive { recipe_files, .. } => {
                Some(recipe_files)
            }
        }
    }

    fn digests(&self, root: &Path) -> Result<Vec<[u8; 32]>, Error> {
        if !self.is_archive() {
            return Ok(Vec::new());
        }
        let inventory = shader::archive::SourceInventory::load_native(root)
            .map_err(|error| format!("native source inventory: {error:?}"))?;
        let unique: HashSet<_> = inventory
            .programs
            .iter()
            .flat_map(|program| program.stages.iter().map(|stage| stage.source))
            .collect();
        let mut digests: Vec<_> = unique.into_iter().collect();
        digests.sort_unstable();
        Ok(digests)
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
