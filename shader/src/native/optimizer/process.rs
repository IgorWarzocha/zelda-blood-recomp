//! Tool lifetime and pipes inside one supervised compiler address budget.
use std::{
    io::{Read, Write},
    process::{Child, Command, Stdio},
};

struct Owned {
    child: Child,
    reaped: bool,
}

impl Owned {
    fn stop(&mut self) {
        if !self.reaped {
            let _ = self.child.kill();
            self.reaped = self.child.wait().is_ok();
        }
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        self.stop();
    }
}

pub(super) fn run(path: &str, options: &[&str], input: &[u8]) -> Result<Vec<u8>, String> {
    super::check_cancel().map_err(|error| error.to_string())?;
    let budget = platform::host::CompilerToolBudget::acquire()
        .map_err(|error| format!("compiler tool memory admission: {error}"))?;
    let mut command = Command::new(path);
    command
        .args(options)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    platform::host::configure_compiler(
        &mut command,
        budget.as_ref().map(|budget| budget.tool_bytes()),
        false,
    );
    let mut owned = Owned {
        child: command
            .spawn()
            .map_err(|error| format!("start {path}: {error}"))?,
        reaped: false,
    };
    let pid = owned.child.id();
    let cancellation = super::cancellation::ChildRegistration::new(&mut owned.child)
        .map_err(|error| format!("supervise {path}: {error}"))?;
    let mut stdin = owned
        .child
        .stdin
        .take()
        .ok_or("compiler tool stdin missing")?;
    let mut stdout = owned
        .child
        .stdout
        .take()
        .ok_or("compiler tool stdout missing")?;
    let mut stderr = owned
        .child
        .stderr
        .take()
        .ok_or("compiler tool stderr missing")?;
    // Retain the Child until actual wait succeeds. An I/O or pipe-thread error
    // must stop/reap the tool BEFORE the worker's full budget is restored.
    let (status, output, error, written) = std::thread::scope(|scope| {
        let writer = std::thread::Builder::new()
            .name("compiler-input".into())
            .spawn_scoped(scope, move || stdin.write_all(input))
            .map_err(|error| {
                owned.stop();
                format!("compiler input thread: {error}")
            })?;
        let errors = std::thread::Builder::new()
            .name("compiler-errors".into())
            .spawn_scoped(scope, move || {
                let mut bytes = Vec::new();
                stderr.read_to_end(&mut bytes).map(|_| bytes)
            })
            .map_err(|error| {
                owned.stop();
                format!("compiler error thread: {error}")
            })?;
        let mut output = Vec::new();
        let read = stdout.read_to_end(&mut output);
        if read.is_err() {
            owned.stop();
        }
        let status = owned.child.wait().map_err(|error| {
            owned.stop();
            format!("wait {path}: {error}")
        })?;
        owned.reaped = true;
        let written = writer
            .join()
            .map_err(|_| "compiler input writer panicked".to_owned())?;
        let error = errors
            .join()
            .map_err(|_| "compiler stderr reader panicked".to_owned())?
            .map_err(|error| format!("read {path} stderr: {error}"))?;
        read.map_err(|error| format!("read {path} stdout: {error}"))?;
        Ok::<_, String>((status, output, error, written))
    })?;
    if !status.success() {
        if cancellation.is_some()
            && platform::host::ChildInterrupt::killed(status)
            && super::cancellation::stopped()
        {
            eprintln!(
                "native.optimizer_cancel child={pid} reaped=true pipes_joined=true status={status}"
            );
            return Err("native shader compilation cancelled".into());
        }
        return Err(format!(
            "{path} exited {status}: {}",
            String::from_utf8_lossy(&error)
        ));
    }
    written.map_err(|error| format!("write {path}: {error}"))?;
    if !error.is_empty() {
        eprintln!(
            "native optimizer diagnostics: {}",
            String::from_utf8_lossy(&error)
        );
    }
    Ok(output)
}
