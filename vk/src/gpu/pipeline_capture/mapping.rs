//! Diagnostic join from the final driver executable to original shader owners.
use crate::Error;
use ash::vk::{self, Handle};
use std::{
    collections::BTreeSet,
    ffi::CStr,
    fmt::Write as _,
    fs::{File, OpenOptions},
    io::Write as _,
    os::unix::fs::OpenOptionsExt,
    path::Path,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

const MAX_PIPELINES: usize = 16_384;
const MAX_BYTES: usize = 16 * 1024 * 1024;

pub(super) struct Mapping(Mutex<Output>);

pub(super) struct Compute<'a> {
    pub source: &'a str,
    pub shader: &'a crate::gpu::game::graphics::DeviceShaderStage<'a>,
}

struct Output {
    file: File,
    pipelines: usize,
    bytes: usize,
    truncated: bool,
}

impl Mapping {
    pub(super) fn new(directory: &Path) -> Result<Self, Error> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        std::fs::create_dir_all(directory).map_err(|_| Error::Memory)?;
        let path = directory.join(format!(
            "pipelines-{}-{}.tsv",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed),
        ));
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&path)
            .map_err(|_| Error::Memory)?;
        file.write_all(b"pid\tpipeline\ttrace_id\tdriver_hash\trecipe\tartifacts\tkind\tsource\tspirv_words\tspirv_fnv1a64\tspecialization\tsubgroup32\tfull_subgroups\n")
            .map_err(|_| Error::Memory)?;
        eprintln!(
            "vk.rgp_pipeline_map path={} max_pipelines={MAX_PIPELINES} max_bytes={MAX_BYTES}; hashes belong to this diagnostic run's final installed pipelines",
            path.display()
        );
        Ok(Self(Mutex::new(Output {
            file,
            pipelines: 0,
            bytes: 0,
            truncated: false,
        })))
    }

    pub(super) fn record(
        &self,
        extension: &ash::khr::pipeline_executable_properties::Device,
        pipeline: vk::Pipeline,
        trace_id: Option<usize>,
        recipe: Option<&[u8; 32]>,
        artifacts: &[(vk::ShaderStageFlags, [u8; 32])],
        compute: Option<Compute<'_>>,
    ) -> Result<(), Error> {
        let mut output = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if output.truncated {
            return Ok(());
        }
        if output.pipelines == MAX_PIPELINES {
            output.truncated = true;
            eprintln!("vk.rgp_pipeline_map truncated=true; diagnostic bound reached");
            return Ok(());
        }
        let details = match compute {
            Some(compute) => {
                let shader = compute.shader;
                if shader.specialization.len() > 256
                    || compute.source.len() > 128
                    || compute.source.contains(['\t', '\n', '\r'])
                {
                    return Err(Error::Unsupported);
                }
                let constants = shader
                    .specialization
                    .iter()
                    .map(|(id, value)| format!("{id}:{value}"))
                    .collect::<Vec<_>>()
                    .join(",");
                // Diagnostic content aid only. This is neither an artifact
                // fingerprint nor a runtime reuse or correctness identity.
                let digest = shader
                    .spirv
                    .iter()
                    .flat_map(|word| word.to_le_bytes())
                    .fold(0xcbf29ce484222325u64, |hash, byte| {
                        (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
                    });
                format!(
                    "compute\t{}\t{}\t0x{digest:016x}\t{}\t{}\t{}",
                    compute.source,
                    shader.spirv.len(),
                    constants,
                    shader.subgroup32,
                    shader.full_subgroups
                )
            }
            None => "graphics\tnvn.native_graphics\t-\t-\t-\t-\t-".into(),
        };
        let info = vk::PipelineInfoKHR::default().pipeline(pipeline);
        let mut count = 0;
        unsafe {
            (extension.fp().get_pipeline_executable_properties_khr)(
                extension.device(),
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
        let mut hashes = BTreeSet::new();
        for index in 0..count {
            let executable = vk::PipelineExecutableInfoKHR::default()
                .pipeline(pipeline)
                .executable_index(index);
            let statistics = unsafe { extension.get_pipeline_executable_statistics(&executable) }
                .map_err(|_| Error::Pipeline)?;
            for statistic in statistics {
                let name = unsafe { CStr::from_ptr(statistic.name.as_ptr()) };
                if name.to_bytes() == b"Driver pipeline hash"
                    && statistic.format == vk::PipelineExecutableStatisticFormatKHR::UINT64
                {
                    hashes.insert(unsafe { statistic.value.u64 });
                }
            }
        }
        if hashes.is_empty() {
            return Err(Error::Unsupported);
        }
        let mut stages = String::new();
        for (index, (stage, artifact)) in artifacts.iter().enumerate() {
            if index != 0 {
                stages.push(',');
            }
            let _ = write!(stages, "{}:{}", stage.as_raw(), hex(artifact));
        }
        let trace_id = trace_id.map_or_else(|| "-".into(), |id| id.to_string());
        let mut rows = String::new();
        for hash in hashes {
            let _ = writeln!(
                rows,
                "{}\t0x{:x}\t{}\t0x{:016x}\t{}\t{}\t{}",
                std::process::id(),
                pipeline.as_raw(),
                trace_id,
                hash,
                recipe.map_or_else(|| "-".into(), hex),
                if stages.is_empty() { "-" } else { &stages },
                details,
            );
        }
        if output.pipelines == MAX_PIPELINES || rows.len() > MAX_BYTES - output.bytes {
            output.truncated = true;
            eprintln!("vk.rgp_pipeline_map truncated=true; diagnostic bound reached");
            return Ok(());
        }
        output
            .file
            .write_all(rows.as_bytes())
            .map_err(|_| Error::Memory)?;
        output.bytes += rows.len();
        output.pipelines += 1;
        Ok(())
    }
}

fn hex(bytes: &[u8; 32]) -> String {
    let mut value = String::with_capacity(64);
    for byte in bytes {
        let _ = write!(value, "{byte:02x}");
    }
    value
}
