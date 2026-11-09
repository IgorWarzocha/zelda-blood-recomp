//! One `totk_xlate --serve` child.
//!
//! The child speaks the same line protocol as `gfx_shader.c`: one JSON request, one
//! reply line. A dead pipe is restarted once. Ampere lowering is not this process.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

pub(crate) struct Lowerer {
    executable: PathBuf,
    child: Option<Child>,
    pending: Vec<u8>,
}

impl Lowerer {
    pub(crate) fn new(executable: PathBuf) -> Self {
        Self {
            executable,
            child: None,
            pending: Vec::new(),
        }
    }

    pub(crate) fn exchange(&mut self, line: &str) -> Result<String, ()> {
        for _ in 0..2 {
            if self.child.is_none() && self.start().is_err() {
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
        let child = Command::new(&self.executable)
            .arg("--serve")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| ())?;
        self.child = Some(child);
        self.pending.clear();
        Ok(())
    }

    fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        self.pending.clear();
    }

    fn once(&mut self, line: &str) -> Result<String, ()> {
        let mut child = self.child.take().ok_or(())?;
        let result = exchange_child(&mut child, &mut self.pending, line);
        if result.is_ok() {
            self.child = Some(child);
        } else {
            let _ = child.kill();
            let _ = child.wait();
        }
        result
    }
}

fn exchange_child(child: &mut Child, pending: &mut Vec<u8>, line: &str) -> Result<String, ()> {
    let mut stdin = child.stdin.take().ok_or(())?;
    let wrote = stdin
        .write_all(line.as_bytes())
        .and_then(|_| stdin.write_all(b"\n"))
        .and_then(|_| stdin.flush());
    child.stdin = Some(stdin);
    wrote.map_err(|_| ())?;
    let mut stdout = child.stdout.take().ok_or(())?;
    let read = read_line(&mut stdout, pending);
    child.stdout = Some(stdout);
    read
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
