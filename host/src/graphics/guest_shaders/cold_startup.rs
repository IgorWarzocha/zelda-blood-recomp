//! Exact startup misses use an owned compiler image, never the game heap.
use super::{
    startup::{ShaderCaps, hex},
    *,
};
use nvn::abi as vk;
use platform::memory::{CompilationPermit, IsolatedAdmissionRequest};
use std::{
    ffi::{OsStr, OsString},
    path::PathBuf,
    process::{Child, Command, ExitCode, ExitStatus, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

const COMMAND: &str = "--nvn-compile-startup";
const NEEDS_MEMORY: u8 = 3;

pub(super) enum Request<'a> {
    Compute(&'a Path),
    Graphics([u8; 32]),
}

pub(super) struct CancelOnDrop<'a>(pub &'a AtomicBool);

impl Drop for CancelOnDrop<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
        CompilationPermit::wake_waiters();
    }
}

pub(super) fn product(
    compiler: &mut n::Compiler,
    root: &Path,
    request: Request<'_>,
    caps: ShaderCaps,
    source: &n::Source,
    spec: &n::Specialization,
    cancel: &AtomicBool,
) -> Result<(bool, Arc<n::Artifact>), BootFault> {
    if !n::uses_external_optimizer() {
        if let Some(hit) = compiler.load_prepared(source, spec).map_err(fault)? {
            return Ok((true, hit));
        }
        if cancel.load(Ordering::Acquire) {
            return Err(fault("native startup shader compilation cancelled"));
        }
        let artifact = compiler.compile(source, spec).map_err(fault)?;
        return Ok((false, artifact));
    }
    isolated(compiler, root, request, caps, source, cancel, |compiler| {
        compiler.load_prepared(source, spec).map_err(fault)
    })
}

pub(super) fn requested_product<'a>(
    compiler: &mut n::Compiler,
    root: &Path,
    isolation_request: impl FnOnce(&mut n::Compiler) -> Result<Request<'a>, BootFault>,
    caps: ShaderCaps,
    demand: &n::ExecutableRequest,
    cancel: &AtomicBool,
) -> Result<(bool, artifact_flights::Compiled), BootFault> {
    if !n::uses_external_optimizer() {
        if let Some((receipt, artifact)) = compiler.load_executable(demand).map_err(fault)? {
            return Ok((true, artifact_flights::Compiled::new(receipt, artifact)));
        }
        if cancel.load(Ordering::Acquire) {
            return Err(fault("native startup shader compilation cancelled"));
        }
        let (receipt, artifact) = compiler.compile_executable(demand).map_err(fault)?;
        return Ok((false, artifact_flights::Compiled::new(receipt, artifact)));
    }
    // The direct compiler needs no serialized request. The external tool
    // worker must be able to reopen its exact inputs in a separate process.
    let request = isolation_request(compiler)?;
    isolated(
        compiler,
        root,
        request,
        caps,
        demand.source(),
        cancel,
        |compiler| {
            compiler
                .load_executable(demand)
                .map(|product| {
                    product.map(|(receipt, artifact)| {
                        artifact_flights::Compiled::new(receipt, artifact)
                    })
                })
                .map_err(fault)
        },
    )
}

fn isolated<T>(
    compiler: &mut n::Compiler,
    root: &Path,
    request: Request<'_>,
    caps: ShaderCaps,
    source: &n::Source,
    cancel: &AtomicBool,
    load: impl Fn(&mut n::Compiler) -> Result<Option<T>, BootFault>,
) -> Result<(bool, T), BootFault> {
    if let Some(hit) = load(compiler)? {
        return Ok((true, hit));
    }
    let code_bytes = source.code().len();
    let initial = CompilationPermit::cold_initial_estimate(code_bytes);
    let retry = CompilationPermit::cold_estimate(code_bytes).saturating_mul(4);
    let (kind, token): (&str, OsString) = match request {
        Request::Compute(path) => ("compute", path.into()),
        Request::Graphics(key) => ("graphics", hex(key).into()),
    };
    let executable = std::env::current_exe().map_err(fault)?;
    let mut previous_budget = 0;
    for (attempt, requested) in [initial, retry].into_iter().enumerate() {
        let permit = if attempt != 0 {
            IsolatedAdmissionRequest::retry(requested).acquire(true, cancel)
        } else {
            CompilationPermit::acquire_isolated(requested, false, cancel)
        }
        .map_err(fault)?;
        let budget = permit.bytes();
        let mode = if attempt == 0 {
            0
        } else if budget > previous_budget {
            1
        } else {
            2
        };
        previous_budget = budget;
        if attempt != 0 {
            eprintln!(
                "native.startup compiler retry admitted kind={kind} preferred_bytes={requested} held_bytes={budget} mode={mode}; enforced child ceiling, checked fallback on allocation failure"
            );
        }
        let mut command = Command::new(&executable);
        command
            .arg(COMMAND)
            .arg(root)
            .arg(kind)
            .arg(&token)
            .args([
                caps.subgroup_size.to_string(),
                caps.subgroup32_stages.as_raw().to_string(),
                u8::from(caps.preserved_float16).to_string(),
                caps.shader_fma.bits().to_string(),
                u8::from(caps.denorm_flush_32).to_string(),
                u8::from(caps.dynamic_texture_offsets).to_string(),
                u8::from(caps.cooperative_matrix).to_string(),
                u8::from(caps.vulkan_memory_model).to_string(),
                caps.sampled_limit.to_string(),
                mode.to_string(),
                caps.max_compute_workgroup_subgroups.to_string(),
                u8::from(caps.canonical_vertex_inputs).to_string(),
            ])
            .env("ZELDA_NATIVE_COMPILER_BUDGET", budget.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null());
        platform::host::configure_compiler(&mut command, Some(budget), true);
        let status = Owned(Some(command.spawn().map_err(fault)?)).wait(cancel)?;
        drop(permit);
        if status.success() {
            let artifact = load(compiler)?
                .ok_or_else(|| fault("startup compiler exited without a checked artifact"))?;
            return Ok((false, artifact));
        }
        if status.code() != Some(i32::from(NEEDS_MEMORY)) {
            return Err(fault(format!("startup shader compiler exited {status}")));
        }
        if attempt == 0 {
            eprintln!(
                "native.startup compiler allocation retry kind={kind} held_bytes={budget} status={status}"
            );
        }
    }
    Err(fault(
        "startup shader exhausted bounded compiler allocation retry",
    ))
}

struct Owned(Option<Child>);

impl Owned {
    fn wait(mut self, cancel: &AtomicBool) -> Result<ExitStatus, BootFault> {
        loop {
            if cancel.load(Ordering::Acquire) {
                return Err(fault("startup shader preparation cancelled"));
            }
            if let Some(status) = self.0.as_mut().unwrap().try_wait().map_err(fault)? {
                self.0 = None;
                return Ok(status);
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = platform::host::kill_compiler_group(child.id());
            let _ = child.wait();
        }
    }
}

pub(crate) fn startup_shader_worker() -> Option<ExitCode> {
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() != Some(OsStr::new(COMMAND)) {
        return None;
    }
    let mut run = || -> Result<(), (u8, String)> {
        let mut request = || -> Result<_, String> {
            let root = PathBuf::from(args.next().ok_or("missing startup compiler root")?);
            let kind = args.next().ok_or("missing startup compiler kind")?;
            let token = args.next().ok_or("missing startup compiler identity")?;
            let mut word = || -> Result<u32, String> {
                args.next()
                    .and_then(|word| word.to_str()?.parse().ok())
                    .ok_or_else(|| "invalid startup compiler capability".into())
            };
            let subgroup_size = word()?;
            let subgroup32_stages = vk::ShaderStageFlags::from_raw(word()?);
            let preserved_float16 = word()? != 0;
            let shader_fma =
                n::FmaFeatures::from_bits(word()?).ok_or("invalid startup FMA widths")?;
            let denorm_flush_32 = word()? != 0;
            let dynamic_texture_offsets = word()? != 0;
            let cooperative_matrix = word()? != 0;
            let vulkan_memory_model = word()? != 0;
            let sampled_limit = word()?;
            let mode = word()?;
            let max_compute_workgroup_subgroups = word()?;
            let canonical_vertex_inputs = word()? != 0;
            let caps = ShaderCaps {
                subgroup_size,
                subgroup32_stages,
                preserved_float16,
                shader_fma,
                denorm_flush_32,
                dynamic_texture_offsets,
                cooperative_matrix,
                vulkan_memory_model,
                sampled_limit,
                max_compute_workgroup_subgroups,
                canonical_vertex_inputs,
            };
            if mode > 2 {
                return Err("invalid startup allocation mode".into());
            }
            let (source, spec) = match kind.to_str() {
                Some("compute") => {
                    let req = shader::compute_requests::load(Path::new(&token))?;
                    (n::Source::load_native(&root, &req.identity)?, req.spec)
                }
                Some("graphics") => {
                    let token = token
                        .to_str()
                        .filter(|s| s.len() == 64 && s.is_ascii())
                        .ok_or("invalid startup graphics identity")?;
                    let mut key = [0; 32];
                    for (byte, pair) in key.iter_mut().zip(token.as_bytes().chunks_exact(2)) {
                        *byte = u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16)
                            .map_err(|_| "invalid startup graphics identity")?;
                    }
                    let req = n::GraphicsRequest::load(&root, key)?;
                    (req.load_source(&root)?, req.specialization)
                }
                _ => return Err("invalid startup compiler kind".into()),
            };
            let spec = caps.specialize(&source, spec).map_err(|e| e.to_string())?;
            Ok((root, source, spec, mode))
        };
        let (root, source, spec, mode) = request().map_err(|error| (1, error))?;
        let mut compiler = n::Compiler::default();
        compiler.set_directory(&root);
        let mut compiler = compiler.fork_worker();
        let result = if mode == 2 {
            compiler.compile_allocation_fallback(&source, &spec)
        } else {
            match compiler.compile(&source, &spec) {
                Err(error) if mode == 1 && error.optimizer_allocation_exhausted() => {
                    eprintln!(
                        "native.startup compiler enters bounded allocation fallback: {error}"
                    );
                    compiler.compile_allocation_fallback(&source, &spec)
                }
                result => result,
            }
        };
        result.map_err(|error| {
            (
                if error.optimizer_allocation_exhausted() {
                    NEEDS_MEMORY
                } else {
                    1
                },
                error.to_string(),
            )
        })?;
        Ok(())
    };
    Some(match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err((code, error)) => {
            eprintln!("native.startup compiler declined: {error}");
            ExitCode::from(code)
        }
    })
}
