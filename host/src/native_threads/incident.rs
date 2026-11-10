//! Failure-only register/frame capture, before the native C island unwinds.
mod report;

use super::Workers;
use crate::active;
use cpu::Cpu;
use kernel::ThreadId;
use memory::{AddressSpace, GuestAddr};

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
