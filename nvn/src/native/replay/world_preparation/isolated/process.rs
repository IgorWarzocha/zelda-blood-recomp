//! Supervise one bounded cold job; retry an allocation death with more credits.
use super::*;
use platform::memory::CompilationPermit;
use std::{
    io::Read,
    os::unix::process::ExitStatusExt,
    process::{Child, Command, Stdio},
    sync::atomic::Ordering,
    time::{Duration, Instant},
};

struct Owned {
    child: Child,
    reaped: bool,
}

impl Drop for Owned {
    fn drop(&mut self) {
        if !self.reaped {
            let _ = platform::host::kill_compiler_group(self.child.id());
            let _ = self.child.wait();
        }
    }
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
    run_admitted(root, kind, token, target, fault, code_bytes, cancel, false)
}

pub(super) fn run_live(
    root: &Path,
    token: &str,
    target: CpuPreparationTarget,
    code_bytes: usize,
    cancel: &AtomicBool,
) -> Result<String, String> {
    run_admitted(root, "exact", token, target, None, code_bytes, cancel, true)
}

fn run_admitted(
    root: &Path,
    kind: &str,
    token: &str,
    target: CpuPreparationTarget,
    fault: Option<[u8; 32]>,
    code_bytes: usize,
    cancel: &AtomicBool,
    live: bool,
) -> Result<String, String> {
    // Guest bytes expand into SPIR-V and the optimizer's pass IR. Actual cold
    // jobs exceeded the former 300–700 MiB ceilings despite ample host RAM.
    // Credits cover both the worker and its optimizer, not just guest decoding.
    let estimate = (512u64 << 20)
        .saturating_add((code_bytes as u64).saturating_mul(131072))
        .max(2u64 << 30);
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let args = [
        kind.to_owned(),
        token.to_owned(),
        target.compute_subgroup_size.to_string(),
        u8::from(target.dynamic_texture_offsets).to_string(),
        u8::from(target.cooperative_matrix).to_string(),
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
    for attempt in 0..2 {
        let requested = estimate.saturating_mul(if attempt == 0 { 1 } else { 4 });
        let permit = if live {
            CompilationPermit::try_acquire_isolated(requested, cancel)
        } else {
            CompilationPermit::acquire_isolated(requested, false, cancel)
        }
        .map_err(|e| e.to_string())?;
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
            "nvn: native CPU isolated begin kind={kind} token={token} attempt={attempt} credits={} address_limit={} live={live} parent_cache={}",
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
        let status = loop {
            if cancel.load(Ordering::Acquire) {
                return Err("native CPU preparation cancelled".into());
            }
            if let Some(status) = owned.child.try_wait().map_err(|e| e.to_string())? {
                owned.reaped = true;
                break status;
            }
            std::thread::sleep(Duration::from_millis(25));
        };
        let mut reply = String::new();
        owned
            .child
            .stdout
            .take()
            .ok_or("native CPU job stdout missing")?
            .take(65537)
            .read_to_string(&mut reply)
            .map_err(|e| e.to_string())?;
        if reply.len() > 65536 {
            return Err("native CPU job reply exceeds bound".into());
        }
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
        if attempt == 0 && retryable {
            eprintln!(
                "nvn: native CPU job terminated/allocator failure kind={kind} token={token} status={status}; retry=1 requested_credits={} completed artifacts retained; signal alone does not establish OOM",
                estimate.saturating_mul(4)
            );
            continue;
        }
        return Err(format!(
            "native CPU job failed kind={kind} token={token} attempt={attempt} status={status}: {diagnostic}; completed products remain durable"
        ));
    }
    Err("native CPU job retry exhausted".into())
}
