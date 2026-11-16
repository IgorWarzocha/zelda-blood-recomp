//! Supervise one bounded cold job; retry an allocation death with more credits.
use super::*;
use platform::memory::CompilationPermit;
use std::{
    io::Read,
    os::unix::process::ExitStatusExt,
    process::{Child, Command, ExitStatus, Stdio},
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};

struct Owned {
    child: Child,
    reaped: bool,
}

impl Owned {
    fn stop(&mut self) {
        if !self.reaped {
            let _ = platform::host::kill_compiler_group(self.child.id());
            self.reaped = self.child.wait().is_ok();
        }
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        self.stop();
    }
}

fn wait_reply(
    owned: &mut Owned,
    cancel: &AtomicBool,
    runtime_cancel: Option<&AtomicBool>,
) -> Result<(ExitStatus, String), String> {
    let stdout = owned
        .child
        .stdout
        .take()
        .ok_or("native CPU job stdout missing")?;
    std::thread::scope(|scope| {
        let reader = std::thread::Builder::new()
            .name("native-cold-reply".into())
            .spawn_scoped(scope, move || {
                let mut bytes = Vec::new();
                stdout
                    .take(65537)
                    .read_to_end(&mut bytes)
                    .map_err(|e| format!("read native CPU job reply: {e}"))?;
                if bytes.len() > 65536 {
                    return Err("native CPU job reply exceeds bound".to_owned());
                }
                String::from_utf8(bytes).map_err(|e| format!("native CPU job reply UTF-8: {e}"))
            })
            .map_err(|e| {
                owned.stop();
                format!("start native CPU job reply reader: {e}")
            })?;
        let mut reader = Some(reader);
        let mut reply = None;
        let status = loop {
            if cancel.load(Ordering::Acquire)
                || runtime_cancel.is_some_and(|stop| stop.load(Ordering::Acquire))
            {
                break Err("native CPU preparation cancelled".to_owned());
            }
            if reader.as_ref().is_some_and(|reader| reader.is_finished()) {
                match reader.take().unwrap().join() {
                    Ok(Ok(bytes)) => reply = Some(bytes),
                    Ok(Err(error)) => break Err(error),
                    Err(_) => break Err("native CPU job reply reader panicked".to_owned()),
                }
            }
            match owned.child.try_wait() {
                Ok(Some(status)) => {
                    owned.reaped = true;
                    break Ok(status);
                }
                Ok(None) => (),
                Err(error) => break Err(format!("wait native CPU job: {error}")),
            }
            std::thread::sleep(Duration::from_millis(25));
        };
        // A full stdout pipe must not prevent child exit. On cancellation or
        // reader failure, stop/reap the entire owned group before joining the
        // reader or releasing the compilation permit outside this function.
        if status.is_err() {
            owned.stop();
        }
        let reply = if let Some(reader) = reader {
            reader
                .join()
                .map_err(|_| "native CPU job reply reader panicked".to_owned())?
        } else {
            reply.ok_or_else(|| "native CPU job reply missing".to_owned())
        };
        Ok((status?, reply?))
    })
}

pub(super) fn run(
    root: &Path,
    kind: &str,
    token: &str,
    target: CpuPreparationTarget,
    fault: Option<[u8; 32]>,
    code_bytes: usize,
    cancel: &AtomicBool,
) -> Result<String, String> {
    run_admitted(
        root, kind, token, target, fault, code_bytes, cancel, None, None,
    )
}

pub(super) fn run_live(
    root: &Path,
    token: &str,
    target: CpuPreparationTarget,
    code_bytes: usize,
    cancel: &AtomicBool,
    pressure: &AtomicU64,
) -> Result<String, String> {
    run_admitted(
        root,
        "exact",
        token,
        target,
        None,
        code_bytes,
        cancel,
        Some(pressure),
        None,
    )
}

pub(super) fn run_prediction(
    root: &Path,
    token: &str,
    target: CpuPreparationTarget,
    code_bytes: usize,
    cancel: &AtomicBool,
    runtime_cancel: &AtomicBool,
) -> Result<Option<String>, String> {
    if cancel.load(Ordering::Acquire) || runtime_cancel.load(Ordering::Acquire) {
        return Ok(None);
    }
    let permit = match CompilationPermit::try_acquire_isolated(
        CompilationPermit::cold_initial_estimate(code_bytes),
        cancel,
    ) {
        Ok(permit) => permit,
        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => return Ok(None),
        Err(error) => return Err(error.to_string()),
    };
    run_admitted(
        root,
        "candidate",
        token,
        target,
        None,
        code_bytes,
        cancel,
        None,
        Some((permit, runtime_cancel)),
    )
    .map(Some)
}

fn run_admitted(
    root: &Path,
    kind: &str,
    token: &str,
    target: CpuPreparationTarget,
    fault: Option<[u8; 32]>,
    code_bytes: usize,
    cancel: &AtomicBool,
    live_pressure: Option<&AtomicU64>,
    prediction: Option<(CompilationPermit, &AtomicBool)>,
) -> Result<String, String> {
    let live = live_pressure.is_some();
    let speculative = prediction.is_some();
    let (mut admitted, runtime_cancel) = match prediction {
        Some((permit, stop)) => (Some(permit), Some(stop)),
        None => (None, None),
    };
    // Guest bytes expand into SPIR-V and the optimizer's pass IR. Actual cold
    // jobs exceeded the former 300–700 MiB ceilings despite ample host RAM.
    // Credits cover both the worker and its optimizer, not just guest decoding.
    let estimate = CompilationPermit::cold_estimate(code_bytes);
    let initial = CompilationPermit::cold_initial_estimate(code_bytes);
    let retry_budget = estimate.saturating_mul(4);
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let args = [
        kind.to_owned(),
        token.to_owned(),
        target.compute_subgroup_size.to_string(),
        u8::from(target.dynamic_texture_offsets).to_string(),
        u8::from(target.cooperative_matrix).to_string(),
        u8::from(target.preserved_float16).to_string(),
        u8::from(target.denorm_flush_32).to_string(),
        fault.map_or_else(|| "-".into(), |sha| hex(&sha)),
    ];
    let mut key = root.as_os_str().as_encoded_bytes().to_vec();
    for arg in &args {
        key.extend_from_slice(&(arg.len() as u64).to_le_bytes());
        key.extend_from_slice(arg.as_bytes());
    }
    let receipt = root
        .join("native-job-receipts")
        .join(n::compiler_identity())
        .join(format!("{}.outcome", hex(&n::preparation_digest(&key))));
    use crate::native::replay::preparation::jobs::{self, Stage};
    let attempts = if speculative { 1 } else { 2 };
    for attempt in 0..attempts {
        jobs::stage(Stage::CreditWait);
        let requested = if attempt == 0 { initial } else { retry_budget };
        let permit = if let Some(permit) = admitted.take() {
            permit
        } else if let Some(pressure) = live_pressure {
            super::admission::acquire(requested, cancel, pressure, token)?
        } else {
            CompilationPermit::acquire_isolated(requested, false, cancel)
                .map_err(|e| e.to_string())?
        };
        jobs::admitted();
        // Keep supervisor reply space outside the worker tree. The worker
        // splits its remaining ceiling with each optimizer before spawning it.
        let supervisor = (permit.bytes() / 8).min(256u64 << 20);
        let address_limit = permit.bytes() - supervisor;
        let started = Instant::now();
        let mut command = Command::new(&exe);
        command
            .arg("--native-preparation-job")
            .arg(root)
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .env("ZELDA_NATIVE_COMPILER_BUDGET", address_limit.to_string())
            .env_remove("ZELDA_NATIVE_PREP_STREAM");
        platform::host::configure_compiler(&mut command, Some(address_limit), true);
        eprintln!(
            "nvn: native CPU isolated begin kind={kind} token={token} attempt={attempt} requested={requested} initial_budget={initial} retry_budget={retry_budget} credits={} address_limit={} live={live} parent_cache={}",
            permit.bytes(),
            address_limit,
            if live { "bounded-live" } else { "weak" },
        );
        let child = command
            .spawn()
            .map_err(|e| format!("spawn native CPU job: {e}"))?;
        let mut owned = Owned {
            child,
            reaped: false,
        };
        jobs::stage(Stage::Running);
        let (status, reply) = wait_reply(&mut owned, cancel, runtime_cancel)?;
        jobs::stage(Stage::Validating);
        let elapsed = started.elapsed().as_millis();
        eprintln!(
            "nvn: native CPU isolated end kind={kind} token={token} attempt={attempt} status={status} elapsed_ms={elapsed} credits={} address_limit={address_limit}",
            permit.bytes()
        );
        n::publish_preparation_record(
            &receipt,
            format!(
                "version\t1\nattempt\t{attempt}\nlimit\t{address_limit}\ncredits\t{}\nelapsed_ms\t{elapsed}\nstatus\t{status}\nreply\t{}\n",
                permit.bytes(),
                hex(reply.as_bytes())
            )
            .as_bytes(),
        )?;
        let diagnostic = reply
            .strip_prefix("failed\t")
            .and_then(|value| decode(value.trim()).ok())
            .unwrap_or_default();
        let retryable = matches!(status.signal(), Some(6 | 9))
            || [
                "bad_alloc",
                "Cannot allocate memory",
                "memory allocation",
                "out of memory",
            ]
            .iter()
            .any(|needle| diagnostic.contains(needle));
        drop(permit);
        if status.success() {
            return Ok(reply);
        }
        if attempt == 0 && retryable && !speculative {
            eprintln!(
                "nvn: native CPU job terminated/allocator failure kind={kind} token={token} status={status}; retry=1 requested_credits={} completed artifacts retained; signal alone does not establish OOM",
                retry_budget
            );
            continue;
        }
        return Err(format!(
            "native CPU job failed kind={kind} token={token} attempt={attempt} status={status}: {diagnostic}; completed products remain durable"
        ));
    }
    Err("native CPU job retry exhausted".into())
}
