//! Maintained SPIRV-Tools performance pipeline with complete artifact reuse.
use super::{Artifact, CompileFailure};
pub(super) mod policy;
mod slots;
mod transform;
use std::{
    io::Write,
    process::{Command, Stdio},
    sync::{
        OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::Instant,
};

static CONFIG: OnceLock<Result<bool, String>> = OnceLock::new();
static COMPILED: AtomicU64 = AtomicU64::new(0);
static CACHE_HITS: AtomicU64 = AtomicU64::new(0);
static INPUT_BYTES: AtomicU64 = AtomicU64::new(0);
static OUTPUT_BYTES: AtomicU64 = AtomicU64::new(0);
static COMPILE_MS: AtomicU64 = AtomicU64::new(0);

pub(super) fn progress() -> super::OptimizerProgress {
    super::OptimizerProgress {
        active: slots::active(),
        completed: COMPILED.load(Ordering::Relaxed),
        cache_hits: CACHE_HITS.load(Ordering::Relaxed),
    }
}

pub(super) fn enabled() -> Result<bool, CompileFailure> {
    CONFIG.get_or_init(|| {
        let enabled = match std::env::var("ZELDA_NATIVE_SPIRV_OPTIMIZE") {
            Err(std::env::VarError::NotPresent) => false,
            Ok(value) if value == "0" => false,
            Ok(value) if value == "1" => true,
            _ => return Err("ZELDA_NATIVE_SPIRV_OPTIMIZE must be 0 or 1".into()),
        };
        if enabled {
            for (path, expected) in [
                (env!("ZELDA_SPIRV_OPT_PATH"), env!("ZELDA_SPIRV_OPT_HASH")),
                (env!("ZELDA_SPIRV_NATIVE_OPT_PATH"), env!("ZELDA_SPIRV_NATIVE_OPT_HASH")),
                (env!("ZELDA_SPIRV_VAL_PATH"), env!("ZELDA_SPIRV_VAL_HASH")),
                (env!("ZELDA_SPIRV_OPT_LIBRARY_PATH"), env!("ZELDA_SPIRV_OPT_LIBRARY_HASH")),
                (env!("ZELDA_SPIRV_CORE_LIBRARY_PATH"), env!("ZELDA_SPIRV_CORE_LIBRARY_HASH")),
            ] {
                let bytes = std::fs::read(path).map_err(|error| format!("read {path}: {error}"))?;
                let actual = crate::identity::hex_encode(&crate::sha256::sha256(&bytes));
                if actual != expected {
                    return Err(format!("SPIRV-Tools input changed since build: {path}; rebuild shader"));
                }
            }
            eprintln!("native compiler: maintained SPIRV-Tools -O, Vulkan1.4, preserve bindings/interface/spec constants, validate input and output; max_active_optimizer_heaps={} per-process, cold preparation uses supervised memory-bounded jobs, typed artifact cache enabled", slots::ACTIVE);
        }
        Ok(enabled)
    }).clone().map_err(CompileFailure::Optimizer)
}

pub(super) fn cache_hit() {
    let count = CACHE_HITS.fetch_add(1, Ordering::Relaxed) + 1;
    if count.is_power_of_two() {
        eprintln!("native optimizer: optimized typed disk-cache hits={count}");
    }
}

fn run(path: &str, options: &[&str], input: &[u8]) -> Result<Vec<u8>, String> {
    let mut command = Command::new(path);
    command
        .args(options)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    platform::host::configure_compiler(&mut command, None, false);
    let mut child = command
        .spawn()
        .map_err(|error| format!("start {path}: {error}"))?;
    let mut stdin = child.stdin.take().ok_or("compiler tool stdin missing")?;
    let (written, output) = std::thread::scope(|scope| {
        let writer = scope.spawn(move || stdin.write_all(input));
        let output = child.wait_with_output();
        (writer.join(), output)
    });
    let output = output.map_err(|error| format!("wait {path}: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "{path} exited {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    written
        .map_err(|_| "compiler input writer panicked".to_owned())?
        .map_err(|error| format!("write {path}: {error}"))?;
    if !output.stderr.is_empty() {
        eprintln!(
            "native optimizer diagnostics: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    Ok(output.stdout)
}

pub(super) fn optimize(
    artifact: &mut Artifact,
    large_cfg: bool,
    dynamic_texture_offsets: bool,
) -> Result<(), CompileFailure> {
    let _slot = slots::Slot::acquire()?;
    let started = Instant::now();
    if large_cfg {
        eprintln!(
            "native optimizer: large-CFG policy=maintained-O/local-redundancy input_words={} function_blocks>8192; global value-numbering exceeded 19GiB on captured native CFG; input/output validation retained",
            artifact.spirv.len()
        );
    }
    let (bytes_in, bytes_out) = transform::optimize(artifact, large_cfg, dynamic_texture_offsets)?;
    INPUT_BYTES.fetch_add(bytes_in, Ordering::Relaxed);
    OUTPUT_BYTES.fetch_add(bytes_out, Ordering::Relaxed);
    COMPILE_MS.fetch_add(started.elapsed().as_millis() as u64, Ordering::Relaxed);
    let count = COMPILED.fetch_add(1, Ordering::Relaxed) + 1;
    if count.is_power_of_two() {
        eprintln!(
            "native optimizer: optimized={count} input_bytes={} output_bytes={} accumulated_cpu_wall_ms={} pipeline=maintained-O-based input_and_output_validated=true",
            INPUT_BYTES.load(Ordering::Relaxed),
            OUTPUT_BYTES.load(Ordering::Relaxed),
            COMPILE_MS.load(Ordering::Relaxed)
        );
    }
    Ok(())
}
