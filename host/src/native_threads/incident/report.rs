use super::super::Workers;
use crate::fault::BootFault;
use kernel::Kernel;
use std::fmt::Write as _;
use std::fs::OpenOptions;
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

impl Workers {
    /// After native/replay joins, persist the original failure and every
    /// available CPU record. Never replace a runtime failure with a report error.
    pub(crate) fn write_incident(
        &self,
        directory: &Path,
        error: &BootFault,
        kernel: &Mutex<Kernel>,
    ) -> io::Result<PathBuf> {
        let mut out = String::from("Zelda Rust runtime incident v1\n");
        if matches!(error, BootFault::RunLimit { .. }) {
            writeln!(out, "diagnostic stop: {error}\n").unwrap();
        } else {
            writeln!(out, "failure: {error}\n").unwrap();
        }
        out.push_str(
            "CPU records are individual failure-callback observations, not a simultaneous stop.\n",
        );
        out.push_str("pc is the last guest dispatch target; SVC events carry their instruction PC. Counter callbacks may expose unflushed register-only locals.\n");
        out.push_str(
            "The kernel view below is taken after all native and replay workers joined.\n\n",
        );
        {
            let kernel = kernel
                .lock()
                .map_err(|_| io::Error::other("incident kernel lock poisoned"))?;
            writeln!(out, "kernel_now_ns: {}", kernel.now()).unwrap();
            writeln!(out, "virtual_cores: {:?}", kernel.cores).unwrap();
            for thread in &kernel.threads.threads {
                writeln!(
                    out,
                    "guest={} handle={:#x} phase={:?} priority={} affinity={:#x} core={:?} entry={:#x} wait={:?}",
                    thread.id.raw(), thread.handle.raw(), thread.phase,
                    thread.priority.raw(), thread.affinity.bits(), thread.current_core,
                    thread.entry, thread.wait,
                )
                .unwrap();
            }
        }
        {
            let snapshots = self
                .incidents
                .lock()
                .map_err(|_| io::Error::other("incident CPU capture lock poisoned"))?;
            writeln!(out, "\nCPU records: {}", snapshots.len()).unwrap();
            for snapshot in snapshots.iter() {
                writeln!(
                    out,
                    "\nguest={} observed_ns={} source={}\npc={:#x} sp={:#x} tls={:#x} tlr={:#x}",
                    snapshot.thread.raw(),
                    snapshot.at_ns,
                    snapshot.source,
                    snapshot.pc,
                    snapshot.sp,
                    snapshot.tls,
                    snapshot.tlr,
                )
                .unwrap();
                if let Some(symbol) = snapshot.dispatch_symbol {
                    writeln!(out, "last_dispatch_symbol: {symbol}").unwrap();
                }
                for (index, value) in snapshot.x[..31].iter().enumerate() {
                    writeln!(out, "x{index}={value:#x}").unwrap();
                }
                for (depth, &(fp, lr)) in snapshot.frames.iter().enumerate() {
                    writeln!(out, "frame={depth} guest_fp={fp:#x} saved_lr={lr:#x}").unwrap();
                }
                writeln!(out, "frame_end: {}", snapshot.frame_end).unwrap();
            }
        }
        // No guest/kernel/capture lock survives file I/O.
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(io::Error::other)?;
        std::fs::create_dir_all(directory)?;
        let path = directory.join(format!(
            "incident-{}-{}.txt",
            stamp.as_nanos(),
            std::process::id()
        ));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)?;
        file.write_all(out.as_bytes())?;
        file.sync_all()?;
        Ok(path)
    }
}
