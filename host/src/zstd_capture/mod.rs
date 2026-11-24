//! Opt-in private observations of reached original entropy helpers.
mod plan;
mod qualification;
mod record;

use crate::{error::Error, map::SharedSpace};
use compiled_guest::NativeGuest;
use cpu::Cpu;
use plan::Decline;
use record::{Record, Registers, Returned};
use std::{
    fs::DirBuilder,
    io::{self, Write},
    os::unix::fs::DirBuilderExt,
    panic::{AssertUnwindSafe, catch_unwind},
    path::PathBuf,
    sync::{
        OnceLock,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed},
    },
};

const FULL_PER_KIND: usize = 8;
const SLOTS_PER_KIND: usize = FULL_PER_KIND + 1;
const ATTEMPTS_PER_KIND: u64 = 4096;
static CAPTURE: OnceLock<Capture> = OnceLock::new();

struct Capture {
    directory: PathBuf,
    space: std::sync::Weak<std::sync::Mutex<memory::AddressSpace>>,
    attempted: [AtomicU64; 2],
    accepted: [AtomicUsize; 2],
    partial: [AtomicBool; 2],
    declined: [AtomicU64; 6],
    panics: AtomicU64,
    active: AtomicU64,
    records: [OnceLock<Record>; SLOTS_PER_KIND * 2],
}

/// Writes bounded owned observations after boot/worker teardown, outside the
/// guest core and AddressSpace owners. Payload files are private and new.
pub(crate) struct Session;

struct Claim<'a> {
    active: &'a AtomicU64,
    retain_for_return: bool,
}

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        if !self.retain_for_return {
            self.active.store(0, Relaxed);
        }
    }
}

pub(crate) fn install(
    native: &mut NativeGuest,
    space: &SharedSpace,
) -> Result<Option<Session>, Error> {
    let Some(directory) = std::env::var_os("ZELDA_ZSTD_CAPTURE") else {
        return Ok(None);
    };
    qualification::qualify(native)?;
    let directory = PathBuf::from(directory);
    if !directory.is_absolute() {
        return Err(qualification::error(
            "ZELDA_ZSTD_CAPTURE needs a new absolute private directory",
        ));
    }
    DirBuilder::new()
        .mode(0o700)
        .create(&directory)
        .map_err(|error| qualification::error(format!("create original Zstd capture: {error}")))?;
    qualification::provenance(&directory.join("provenance.txt"), native).map_err(|error| {
        qualification::error(format!("record original Zstd provenance: {error}"))
    })?;
    let capture = Capture {
        directory,
        space: std::sync::Arc::downgrade(space),
        attempted: std::array::from_fn(|_| AtomicU64::new(0)),
        accepted: std::array::from_fn(|_| AtomicUsize::new(0)),
        partial: std::array::from_fn(|_| AtomicBool::new(false)),
        declined: std::array::from_fn(|_| AtomicU64::new(0)),
        panics: AtomicU64::new(0),
        active: AtomicU64::new(0),
        records: std::array::from_fn(|_| OnceLock::new()),
    };
    CAPTURE
        .set(capture)
        .map_err(|_| qualification::error("original Zstd capture already installed"))?;
    // SAFETY: native is still its exclusive startup owner. Every selected PC
    // belongs to the verified complete original main. invoke is process-lived,
    // borrows Cpu read-only and neither enters/schedules guest work nor changes
    // any mapping, GPU publication or GuestCore owner.
    unsafe { native.observe_original_calls(&qualification::ENTRIES, invoke) }
        .map_err(|error| qualification::error(error.to_string()))?;
    eprintln!(
        "host: bounded original Zstd capture enabled (16 memory records, two register-only records)"
    );
    Ok(Some(Session))
}

unsafe extern "C" fn invoke(cpu: *const Cpu, phase: u32, address: u64, cookie: u64) -> u64 {
    let Some(capture) = CAPTURE.get() else {
        return 0;
    };
    let result = catch_unwind(AssertUnwindSafe(|| {
        let Some(cpu) = (unsafe { cpu.as_ref() }) else {
            return 0;
        };
        match phase {
            1 => capture.begin(cpu, address),
            2 => {
                capture.returned(cpu, cookie);
                0
            }
            _ => 0,
        }
    }));
    result.unwrap_or_else(|_| {
        capture.panics.fetch_add(1, Relaxed);
        0
    })
}

impl Capture {
    fn observe_cpu<T>(
        &self,
        observe: impl FnOnce(&memory::CpuReadLoan<'_>) -> Result<T, Decline>,
    ) -> Result<T, Decline> {
        // Borrow the original live process owner. The diagnostic must not keep
        // guest mappings or their broker/file owners alive after teardown.
        let space = self.space.upgrade().ok_or(Decline::Memory)?;
        let space = space.try_lock().map_err(|_| Decline::Contended)?;
        space.diagnostic_cpu_read(observe).ok_or(Decline::Memory)?
    }

    fn begin(&self, cpu: &Cpu, address: u64) -> u64 {
        let Some(kind) = qualification::ENTRIES
            .iter()
            .position(|&entry| entry == address)
        else {
            return 0;
        };
        if self.attempted[kind].fetch_add(1, Relaxed) >= ATTEMPTS_PER_KIND
            || self.accepted[kind].load(Relaxed) >= FULL_PER_KIND
        {
            return 0;
        }
        // At most one original call owns an in-flight capture. Other calls
        // execute normally without observation, never waiting for this claim.
        if self
            .active
            .compare_exchange(0, u64::MAX, Relaxed, Relaxed)
            .is_err()
        {
            return 0;
        }
        let mut claim = Claim {
            active: &self.active,
            retain_for_return: false,
        };
        let before = Registers::capture(cpu);
        let memory = self.observe_cpu(|loan| plan::before(loan, cpu, kind));
        let slot = match &memory {
            Ok(_) => {
                let Ok(slot) = self.accepted[kind]
                    .fetch_update(Relaxed, Relaxed, |n| (n < FULL_PER_KIND).then_some(n + 1))
                else {
                    return 0;
                };
                slot
            }
            Err(reason) => {
                self.declined[*reason as usize].fetch_add(1, Relaxed);
                if self.partial[kind].swap(true, Relaxed) {
                    return 0;
                }
                FULL_PER_KIND
            }
        } + kind * SLOTS_PER_KIND;
        let record = Record {
            entry: address,
            before,
            memory,
            after: OnceLock::new(),
        };
        if self.records[slot].set(record).is_err() {
            return 0;
        }
        let cookie = (slot + 1) as u64;
        self.active.store(cookie, Relaxed);
        claim.retain_for_return = true;
        cookie
    }

    fn returned(&self, cpu: &Cpu, cookie: u64) {
        let Some(record) = cookie
            .checked_sub(1)
            .and_then(|id| self.records.get(id as usize))
            .and_then(OnceLock::get)
        else {
            return;
        };
        if self
            .active
            .compare_exchange(cookie, u64::MAX, Relaxed, Relaxed)
            .is_err()
        {
            return;
        }
        let _claim = Claim {
            active: &self.active,
            retain_for_return: false,
        };
        let registers = Registers::capture(cpu);
        let memory = match &record.memory {
            Ok(before) => self.observe_cpu(|loan| plan::after(loan, before)),
            Err(_) => Err(Decline::RegisterOnly),
        };
        if let Err(reason) = memory {
            self.declined[reason as usize].fetch_add(1, Relaxed);
        }
        let _ = record.after.set(Returned { registers, memory });
    }

    fn write(&self) -> io::Result<()> {
        let mut rows = Vec::new();
        for (slot, record) in self
            .records
            .iter()
            .enumerate()
            .filter_map(|(i, r)| r.get().map(|r| (i, r)))
        {
            let id = slot + 1;
            record::write(
                &self.directory.join(format!("call-{id:02}.bin")),
                id,
                record,
            )?;
            let returned = record.after.get();
            let before = record
                .memory
                .as_ref()
                .map_or_else(|e| e.name(), |_| "selected_ranges_captured");
            let after = returned.map_or("unobserved_return", |r| {
                r.memory
                    .as_ref()
                    .map_or_else(|e| e.name(), |_| "selected_ranges_captured")
            });
            let value =
                returned.map_or("null".into(), |r| format!("\"{:#x}\"", r.registers.result));
            let pc = returned.map_or("null".into(), |r| {
                format!("\"{:#x}\"", r.registers.published_pc)
            });
            let lr = returned.map_or("null".into(), |r| {
                format!("\"{:#x}\"", r.registers.link_register)
            });
            rows.push(format!(
                "{{\"id\":{id},\"entry\":\"{:#x}\",\"entry_memory\":\"{before}\",\"returned\":{},\"published_pc\":{pc},\"return_link_register\":{lr},\"return_value\":{value},\"exit_memory\":\"{after}\"}}",
                record.entry, returned.is_some()
            ));
        }
        let mut summary = record::create(&self.directory.join("capture.json"))?;
        writeln!(
            summary,
            "{{\"schema\":1,\"replacement_enabled\":false,\"main_sha256\":\"{}\",\"attempted\":[{},{}],\"declined\":{:?},\"callback_panics\":{},\"records\":[{}]}}",
            qualification::MAIN_SHA256,
            self.attempted[0].load(Relaxed),
            self.attempted[1].load(Relaxed),
            self.declined.each_ref().map(|n| n.load(Relaxed)),
            self.panics.load(Relaxed),
            rows.join(",\n")
        )?;
        summary.flush()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Some(capture) = CAPTURE.get() {
            if let Err(error) = capture.write() {
                eprintln!("host: original Zstd private capture could not be completed: {error}");
            }
        }
    }
}
