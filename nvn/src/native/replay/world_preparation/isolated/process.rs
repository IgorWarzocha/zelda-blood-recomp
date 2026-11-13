//! Supervise one bounded cold job; retry an allocation death once, exclusively.
use super::*;
use platform::memory::CompilationPermit;
use std::{
    io::Read,
    os::unix::process::ExitStatusExt,
    process::{Child, Command, Stdio},
    sync::atomic::Ordering,
    time::Duration,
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
    let estimate = (256u64 << 20).saturating_add((code_bytes as u64).saturating_mul(32768));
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
        let permit = CompilationPermit::acquire_isolated(estimate, attempt == 1, cancel)
            .map_err(|e| e.to_string())?;
        let mut command = Command::new(&exe);
        command
            .arg("--native-preparation-job")
            .arg(root)
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .env_remove("ZELDA_NATIVE_PREP_STREAM");
        platform::host::configure_compiler(&mut command, Some(permit.bytes()), true);
        eprintln!(
            "nvn: native CPU isolated begin kind={kind} token={token} attempt={attempt} address_limit={} parent_cache=weak",
            permit.bytes()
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
        n::publish_preparation_record(
            &receipt,
            format!(
                "version\t1\nattempt\t{attempt}\nlimit\t{}\nstatus\t{status}\nreply\t{}\n",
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
                "nvn: native CPU job terminated/allocator failure kind={kind} token={token} status={status}; retry=1 exclusive=true, completed artifacts retained; signal alone does not establish OOM"
            );
            continue;
        }
        return Err(format!(
            "native CPU job failed kind={kind} token={token} attempt={attempt} status={status}: {diagnostic}; completed products remain durable"
        ));
    }
    Err("native CPU job retry exhausted".into())
}
