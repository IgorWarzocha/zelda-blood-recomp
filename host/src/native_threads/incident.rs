//! Failure-only register/frame capture and bounded incident reports.

use super::Workers;
use crate::{active, fault::BootFault};
use cpu::Cpu;
use kernel::{Kernel, ThreadId};
use memory::{AddressSpace, GuestAddr};
use std::fmt::Write as _;
use std::fs::OpenOptions;
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_INCIDENT_FILES: usize = 10;

#[derive(Clone)]
pub(super) struct Snapshot {
    thread: ThreadId,
    source: String,
    at_ns: u64,
    x: [u64; 32],
    pc: u64,
    dispatch_symbol: Option<&'static str>,
    sp: u64,
    tls: u64,
    tlr: u64,
    frames: Vec<(u64, u64)>,
    frame_end: String,
}

impl Workers {
    /// This is called only on failure, never on the normal callback hot path.
    pub(crate) fn remember_fault(&self, cpu: &Cpu, source: String) {
        let (thread, space) = active::with_rest(|rest| (rest.thread, rest.space.clone()));
        match self.incidents.lock() {
            Ok(snapshots) if snapshots.iter().any(|snapshot| snapshot.thread == thread) => return,
            Ok(_) => {}
            Err(_) => {
                eprintln!("host: incident CPU capture unavailable: capture lock poisoned");
                return;
            }
        }
        let (frames, frame_end) = match space.lock() {
            Ok(space) => frames(&space, cpu.x[29]),
            Err(_) => (Vec::new(), "guest address-space lock poisoned".into()),
        };
        let snapshot = Snapshot {
            thread,
            source,
            at_ns: self.now(),
            x: cpu.x,
            pc: cpu.pc,
            dispatch_symbol: active::with_boot(|boot| {
                boot.registry.name_at(host_cb::GuestAddr::new(cpu.pc))
            }),
            sp: cpu.sp,
            tls: cpu.tpidr,
            tlr: cpu.tpidrro,
            frames,
            frame_end,
        };
        match self.incidents.lock() {
            Ok(mut snapshots) => {
                // A nested guest call may already have captured the same CPU
                // before returning through its outer native entry.
                if !snapshots.iter().any(|saved| saved.thread == thread) {
                    snapshots.push(snapshot);
                }
            }
            Err(_) => eprintln!("host: incident CPU capture unavailable: capture lock poisoned"),
        }
    }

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
                    thread.id.raw(),
                    thread.handle.raw(),
                    thread.phase,
                    thread.priority.raw(),
                    thread.affinity.bits(),
                    thread.current_core,
                    thread.entry,
                    thread.wait,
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
        prune_incidents(directory, MAX_INCIDENT_FILES);
        Ok(path)
    }
}

fn prune_incidents(directory: &Path, keep: usize) {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return;
    };
    let mut files: Vec<(u128, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name();
            let text = name.to_str()?;
            let rest = text.strip_prefix("incident-")?.strip_suffix(".txt")?;
            let stamp = rest.split('-').next()?.parse::<u128>().ok()?;
            Some((stamp, entry.path()))
        })
        .collect();
    if files.len() <= keep {
        return;
    }
    files.sort_unstable_by_key(|(stamp, _)| *stamp);
    for (_, old) in &files[..files.len() - keep] {
        let _ = std::fs::remove_file(old);
    }
}

fn frames(space: &AddressSpace, mut fp: u64) -> (Vec<(u64, u64)>, String) {
    let mut frames = Vec::new();
    for _ in 0..32 {
        if fp == 0 {
            return (frames, "null frame link".into());
        }
        if fp >= memory::ADDRESS_LIMIT || fp & 7 != 0 {
            return (frames, format!("invalid guest frame pointer {fp:#x}"));
        }
        if frames.iter().any(|&(seen, _)| seen == fp) {
            return (frames, format!("frame cycle at {fp:#x}"));
        }
        let mut bytes = [0; 16];
        if let Err(error) = space.read(GuestAddr::new(fp), &mut bytes) {
            return (frames, format!("frame read at {fp:#x}: {error:?}"));
        }
        let next = u64::from_le_bytes(bytes[..8].try_into().unwrap());
        let lr = u64::from_le_bytes(bytes[8..].try_into().unwrap());
        frames.push((fp, lr));
        fp = next;
    }
    (frames, "32-frame capture limit".into())
}
