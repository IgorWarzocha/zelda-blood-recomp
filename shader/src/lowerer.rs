//! One `totk_xlate --serve` child.
//!
//! The child speaks the same line protocol as `gfx_shader.c`: one JSON request, one
//! reply line. A dead pipe is restarted once. Ampere lowering is not this process.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Clone, Default)]
pub(crate) struct Cancel {
    child: Arc<Mutex<Option<Child>>>,
    cancelled: Arc<AtomicBool>,
}

impl Cancel {
    pub(crate) fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        if let Some(child) = self
            .child
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_mut()
        {
            terminate(child);
        }
    }
}

// The translator and its spirv-opt children share a process group owned by us.
// The unreaped Child keeps this PID from being reused while cancellation runs.
#[allow(unsafe_code)]
fn terminate(child: &mut Child) {
    #[cfg(unix)]
    {
        unsafe extern "C" {
            fn kill(pid: i32, signal: i32) -> i32;
        }
        if let Ok(pid) = i32::try_from(child.id()) {
            unsafe {
                kill(-pid, 9);
            }
        }
    }
    let _ = child.kill();
}

pub(crate) struct Lowerer {
    executable: PathBuf,
    pipes: Option<(ChildStdin, ChildStdout)>,
    cancel: Cancel,
    pending: Vec<u8>,
}

impl Lowerer {
    pub(crate) fn new(executable: PathBuf) -> Self {
        Self {
            executable,
            pipes: None,
            cancel: Cancel::default(),
            pending: Vec::new(),
        }
    }

    pub(crate) fn fork(&self) -> Self {
        Self::new(self.executable.clone())
    }

    pub(crate) fn cancellation(&self) -> Cancel {
        self.cancel.clone()
    }

    pub(crate) fn exchange(&mut self, line: &str) -> Result<String, ()> {
        for _ in 0..2 {
            if self.cancel.cancelled.load(Ordering::Acquire) {
                return Err(());
            }
            if self.pipes.is_none() && self.start().is_err() {
                continue;
            }
            match self.once(line) {
                Ok(reply) => return Ok(reply),
                Err(()) => self.stop(),
            }
        }
        Err(())
    }

    fn start(&mut self) -> Result<(), ()> {
        if self.executable.as_os_str().is_empty() {
            return Err(());
        }
        let mut command = Command::new(&self.executable);
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        let mut child = command
            .arg("--serve")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| ())?;
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            terminate(&mut child);
            let _ = child.wait();
            return Err(());
        };
        let mut owner = self.cancel.child.lock().unwrap_or_else(|e| e.into_inner());
        if self.cancel.cancelled.load(Ordering::Acquire) {
            terminate(&mut child);
            let _ = child.wait();
            return Err(());
        }
        *owner = Some(child);
        self.pipes = Some((stdin, stdout));
        self.pending.clear();
        Ok(())
    }

    fn stop(&mut self) {
        self.pipes = None;
        if let Some(mut child) = self
            .cancel
            .child
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            terminate(&mut child);
            let _ = child.wait();
        }
        self.pending.clear();
    }

    fn once(&mut self, line: &str) -> Result<String, ()> {
        let (stdin, stdout) = self.pipes.as_mut().ok_or(())?;
        stdin
            .write_all(line.as_bytes())
            .and_then(|_| stdin.write_all(b"\n"))
            .and_then(|_| stdin.flush())
            .map_err(|_| ())?;
        read_line(stdout, &mut self.pending)
    }
}

impl Drop for Lowerer {
    fn drop(&mut self) {
        self.stop();
    }
}

fn read_line(stdout: &mut impl Read, pending: &mut Vec<u8>) -> Result<String, ()> {
    let mut tmp = [0u8; 1024];
    loop {
        if let Some(pos) = pending.iter().position(|byte| *byte == b'\n') {
            let line: Vec<u8> = pending.drain(..=pos).collect();
            let mut end = line.len();
            if end > 0 && line[end - 1] == b'\n' {
                end -= 1;
            }
            if end > 0 && line[end - 1] == b'\r' {
                end -= 1;
            }
            return Ok(String::from_utf8_lossy(&line[..end]).into_owned());
        }
        if pending.len() > 64 * 1024 {
            pending.clear();
            return Err(());
        }
        let n = stdout.read(&mut tmp).map_err(|_| ())?;
        if n == 0 {
            return Err(());
        }
        pending.extend_from_slice(&tmp[..n]);
    }
}
