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
        file.write_all(b"pid\tpipeline\ttrace_id\tdriver_hash\trecipe\tartifacts\n")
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
        recipe: &[u8; 32],
        artifacts: &[(vk::ShaderStageFlags, [u8; 32])],
    ) -> Result<(), Error> {
        let mut output = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if output.truncated {
            return Ok(());
        }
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
                "{}\t0x{:x}\t{}\t0x{:016x}\t{}\t{}",
                std::process::id(),
                pipeline.as_raw(),
                trace_id,
                hash,
                hex(recipe),
                stages,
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
