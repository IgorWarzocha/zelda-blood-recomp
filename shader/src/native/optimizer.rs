//! Maintained SPIRV-Tools performance pipeline with complete artifact reuse.
use super::{Artifact, CompileFailure};
pub(super) mod policy;
mod slots;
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
    let input: Vec<_> = artifact
        .spirv
        .iter()
        .flat_map(|word| word.to_le_bytes())
        .collect();
    let mut options = policy::options(large_cfg);
    let mut validation = vec!["--target-env", "vulkan1.4", "-"];
    if dynamic_texture_offsets {
        // This option validates maintenance8's enabled-device contract; it does
        // not suppress any other input or output validation.
        let flags = env!("ZELDA_SPIRV_DYNAMIC_OFFSET_OPTIONS").split_whitespace();
        options.extend(flags.clone());
        validation.extend(flags);
    }
    if large_cfg {
        eprintln!(
            "native optimizer: large-CFG policy=maintained-O/local-redundancy input_words={} function_blocks>8192; global value-numbering exceeded 19GiB on captured native CFG; input/output validation retained",
            artifact.spirv.len()
        );
    }
    let output = run(env!("ZELDA_SPIRV_NATIVE_OPT_PATH"), &options, &input)
        .map_err(CompileFailure::Optimizer)?;
    if output.len() < 20 || output.len() % 4 != 0 || output[..4] != 0x07230203u32.to_le_bytes() {
        return Err(CompileFailure::Optimizer(
            "malformed optimized SPIR-V".into(),
        ));
    }
    run(env!("ZELDA_SPIRV_VAL_PATH"), &validation, &output).map_err(CompileFailure::Optimizer)?;
    artifact.spirv = output
        .chunks_exact(4)
        .map(|word| u32::from_le_bytes(word.try_into().unwrap()))
        .collect();
    let mut identity = output;
    let bytes_out = identity.len() as u64;
    identity.extend_from_slice(&artifact.abi_version.to_le_bytes());
    identity.extend_from_slice(&(artifact.stage.native_index() as u32).to_le_bytes());
    artifact.fingerprint = crate::sha256::sha256(&identity);
    INPUT_BYTES.fetch_add(input.len() as u64, Ordering::Relaxed);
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
