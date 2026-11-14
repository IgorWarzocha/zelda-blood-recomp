//! Opt-in host-address evidence, independent of guest admission and completion.
use super::Buffer;
use crate::gpu::resource_identity::Identity;
use ash::vk::{self, Handle};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    fmt::Write,
    sync::{Arc, Mutex, OnceLock},
};

const LIVE_LIMIT: usize = 65536;
const RETIRED_LIMIT: usize = 8192;
const SUBMISSION_LIMIT: usize = 8;
const SUBMISSION_BUFFERS: usize = 16384;
const LOW48: u64 = (1 << 48) - 1;
const OUTPUT_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone)]
struct Entry {
    identity: u64,
    incarnation: u64,
    device: u64,
    buffer: u64,
    memory: u64,
    memory_offset: u64,
    address: u64,
    capacity: u64,
    size: u64,
    kind: &'static str,
    state: &'static str,
    id: Option<u64>,
    owner: u64,
    recording: u64,
    submitted: u64,
    last_bind: u64,
    sparse_allocations: u64,
    // Sparse ranges are buffer offsets, lengths and backing VkDeviceMemory.
    sparse: Vec<(u64, u64, u64)>,
}

struct Submission {
    owner: u64,
    recording: u64,
    value: u64,
    omitted: usize,
    completed: bool,
    buffers: Vec<Arc<Entry>>,
}

#[derive(Default)]
struct Ledger {
    live: BTreeMap<u64, Arc<Entry>>,
    recordings: BTreeMap<(u64, u64), BTreeSet<u64>>,
    retired: VecDeque<Arc<Entry>>,
    submissions: VecDeque<Submission>,
    omitted_live: u64,
    evicted_retired: u64,
    evicted_submissions: u64,
    omitted_submissions: u64,
    zero_addresses: u64,
}

impl Ledger {
    fn unindex(&mut self, key: (u64, u64), identity: u64) {
        let members = self.recordings.get_mut(&key).expect("live recording index");
        assert!(members.remove(&identity), "live recording member");
        if members.is_empty() {
            self.recordings.remove(&key);
        }
    }

    fn insert(&mut self, entry: Entry) {
        let identity = entry.identity;
        let key = (entry.owner, entry.recording);
        if let Some(old) = self.live.insert(identity, Arc::new(entry)) {
            self.unindex((old.owner, old.recording), identity);
        }
        self.recordings.entry(key).or_default().insert(identity);
    }

    fn record(&mut self, identity: u64, id: u64, owner: u64, recording: u64) {
        let Some(entry) = self.live.get(&identity) else {
            return;
        };
        let old = (entry.owner, entry.recording);
        let key = (owner, recording);
        if old == key && entry.id == Some(id) && entry.state == "recorded" {
            return;
        }
        if old != key {
            self.unindex(old, identity);
            self.recordings.entry(key).or_default().insert(identity);
        }
        let entry = Arc::make_mut(self.live.get_mut(&identity).unwrap());
        entry.id = Some(id);
        entry.owner = owner;
        entry.recording = recording;
        entry.state = "recorded";
    }
}

fn ledger() -> Option<&'static Mutex<Ledger>> {
    static LEDGER: OnceLock<Option<Mutex<Ledger>>> = OnceLock::new();
    LEDGER
        .get_or_init(|| {
            std::env::var_os("ZELDA_HOST_BDA_LEDGER").map(|_| Mutex::new(Ledger::default()))
        })
        .as_ref()
}

impl Buffer {
    pub(in crate::gpu) fn track_address(
        self,
        device: &ash::Device,
        usage: vk::BufferUsageFlags,
    ) -> Self {
        let Some(ledger) = ledger() else { return self };
        if !usage.contains(vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS) {
            return self;
        }
        let address = unsafe {
            device.get_buffer_device_address(
                &vk::BufferDeviceAddressInfo::default().buffer(self.buffer),
            )
        };
        if address == 0 {
            ledger
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .zero_addresses += 1;
            return self;
        }
        let entry = Entry {
            identity: self.identity.value(),
            incarnation: 0,
            device: device.handle().as_raw(),
            buffer: self.buffer.as_raw(),
            memory: self.memory.as_raw(),
            memory_offset: self
                .shared_snapshot
                .as_ref()
                .map_or(0, |lease| lease.offset),
            address,
            capacity: self.capacity,
            size: self.size,
            kind: if usage.contains(crate::gpu::descriptor_heap::BUFFER_USAGE) {
                "descriptor-heap"
            } else if self.is_sparse() {
                "sparse"
            } else if self.is_imported() {
                "imported"
            } else if self.is_snapshot() {
                "snapshot"
            } else {
                "dense"
            },
            state: "allocated",
            id: None,
            owner: 0,
            recording: 0,
            submitted: 0,
            last_bind: 0,
            sparse_allocations: 0,
            sparse: Vec::new(),
        };
        let mut ledger = ledger.lock().unwrap_or_else(|p| p.into_inner());
        if ledger.live.len() < LIVE_LIMIT {
            ledger.insert(entry);
        } else {
            ledger.omitted_live += 1;
        }
        self
    }
}

pub(in crate::gpu) fn refresh(buffer: &Buffer, id: Option<u64>, state: &'static str) {
    let Some(ledger) = ledger() else { return };
    let mut ledger = ledger.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(entry) = ledger.live.get_mut(&buffer.identity.value()) {
        let entry = Arc::make_mut(entry);
        entry.size = buffer.size;
        entry.state = state;
        if state == "active" {
            entry.incarnation += 1;
        }
        if id.is_some() || state == "active" {
            entry.id = id;
        }
        if buffer.is_snapshot() && entry.kind != "descriptor-heap" {
            entry.kind = "snapshot";
        }
        if let Some(pages) = &buffer.sparse {
            entry.last_bind = pages.last_bind;
            entry.sparse_allocations = pages.allocation_count();
            entry.sparse = pages.address_ranges();
        }
    }
}

pub(in crate::gpu) fn state(identity: Identity, state: &'static str) {
    let Some(ledger) = ledger() else { return };
    let mut ledger = ledger.lock().unwrap_or_else(|p| p.into_inner());
    if state == "destroyed" {
        if let Some(mut entry) = ledger.live.remove(&identity.value()) {
            ledger.unindex((entry.owner, entry.recording), identity.value());
            Arc::make_mut(&mut entry).state = state;
            if ledger.retired.len() == RETIRED_LIMIT {
                ledger.retired.pop_front();
                ledger.evicted_retired += 1;
            }
            ledger.retired.push_back(entry);
        }
    } else if let Some(entry) = ledger.live.get_mut(&identity.value()) {
        Arc::make_mut(entry).state = state;
    }
}

pub(in crate::gpu) fn used(buffer: &Buffer, id: u64, owner: u64, recording: u64) {
    let Some(ledger) = ledger() else { return };
    let mut ledger = ledger.lock().unwrap_or_else(|p| p.into_inner());
    ledger.record(buffer.identity.value(), id, owner, recording);
}

pub(in crate::gpu) fn submitted(owner: u64, recording: u64, value: u64) {
    let Some(ledger) = ledger() else { return };
    let mut ledger = ledger.lock().unwrap_or_else(|p| p.into_inner());
    let mut submission = Submission {
        owner,
        recording,
        value,
        omitted: 0,
        completed: false,
        buffers: Vec::new(),
    };
    let Ledger {
        live, recordings, ..
    } = &mut *ledger;
    // Match the live map's identity order, including which rows hit the bound.
    // Membership survives submission until reassignment or actual destruction.
    for identity in recordings.get(&(owner, recording)).into_iter().flatten() {
        let entry = live.get_mut(identity).expect("indexed live allocation");
        assert_eq!((entry.owner, entry.recording), (owner, recording));
        Arc::make_mut(entry).submitted = value;
        if submission.buffers.len() < SUBMISSION_BUFFERS {
            submission.buffers.push(entry.clone());
        } else {
            submission.omitted += 1;
        }
    }
    if ledger.submissions.len() == SUBMISSION_LIMIT {
        if let Some(index) = ledger.submissions.iter().position(|s| s.completed) {
            ledger.submissions.remove(index);
            ledger.evicted_submissions += 1;
        } else {
            ledger.omitted_submissions += 1;
            return;
        }
    }
    ledger.submissions.push_back(submission);
}

pub(in crate::gpu) fn completed(owner: u64, value: u64) {
    let Some(ledger) = ledger() else { return };
    let mut ledger = ledger.lock().unwrap_or_else(|p| p.into_inner());
    for submission in &mut ledger.submissions {
        if submission.owner == owner && submission.value <= value {
            submission.completed = true;
        }
    }
}

fn append(text: &mut String, line: &str) -> bool {
    if text.len() + line.len() > OUTPUT_BYTES - 1024 {
        return false;
    }
    text.push_str(line);
    true
}

fn entry_text(text: &mut String, section: &str, entry: &Entry, fault: Option<u64>) -> bool {
    if text.len() > OUTPUT_BYTES - 2048 {
        return false;
    }
    let base = entry.address & LOW48;
    let offset = fault.map(|address| (address & LOW48).wrapping_sub(base));
    let matches = offset.is_some_and(|offset| offset < entry.capacity);
    let committed = offset
        .filter(|&offset| offset < entry.capacity)
        .and_then(|offset| {
            if entry.kind != "sparse" {
                return Some(true);
            }
            if entry
                .sparse
                .iter()
                .any(|&(base, bytes, _)| offset >= base && offset - base < bytes)
            {
                Some(true)
            } else if entry.sparse.len() as u64 == entry.sparse_allocations {
                Some(false)
            } else {
                None
            }
        });
    let mut line = String::new();
    let _ = writeln!(
        line,
        "{section} identity={} incarnation={} device={:#x} vk_buffer={:#x} memory={:#x} memory_offset={:#x} bda={:#x} low48={base:#x} size={:#x} capacity={:#x} kind={} state={} id={:?} owner={} recording={} submitted={} last_sparse_bind={} sparse_allocations={} sparse_ranges_captured={} fault_low48_match={matches} fault_offset={offset:#x?} fault_committed={committed:?}",
        entry.identity,
        entry.incarnation,
        entry.device,
        entry.buffer,
        entry.memory,
        entry.memory_offset,
        entry.address,
        entry.size,
        entry.capacity,
        entry.kind,
        entry.state,
        entry.id,
        entry.owner,
        entry.recording,
        entry.submitted,
        entry.last_bind,
        entry.sparse_allocations,
        entry.sparse.len()
    );
    append(text, &line)
}

pub(in crate::gpu) fn snapshot(device: u64, fault: Option<u64>) -> String {
    let Some(ledger) = ledger() else {
        return "host_bda_ledger=disabled; enable ZELDA_HOST_BDA_LEDGER=<fault-output-path> before startup\n".into();
    };
    let ledger = ledger.lock().unwrap_or_else(|p| p.into_inner());
    let mut text = format!(
        "host_bda_ledger_v1 device={device:#x} fault={fault:#x?} omitted_live={} evicted_retired={} evicted_submissions={} omitted_submissions={} live_limit={LIVE_LIMIT} retired_limit={RETIRED_LIMIT} submission_limit={SUBMISSION_LIMIT} submission_buffer_limit={SUBMISSION_BUFFERS} sparse_range_limit=4096; pending captured submissions never evicted before physical verdict; low48 matches are candidates, not causal attribution; bind/use values are separate timelines; recorded/submitted never proves physical completion\n",
        ledger.omitted_live,
        ledger.evicted_retired,
        ledger.evicted_submissions,
        ledger.omitted_submissions
    );
    let mut omitted_rows = 0usize;
    let mut omitted_ranges = 0usize;
    let mut ordered = Vec::new();
    // Preserve pending physical-verdict metadata before completed/live archives.
    for completed in [false, true] {
        for submission in ledger
            .submissions
            .iter()
            .rev()
            .filter(|s| s.completed == completed)
        {
            let row = format!(
                "submission owner={} recording={} value={} omitted={} physically_completed={}\n",
                submission.owner,
                submission.recording,
                submission.value,
                submission.omitted,
                submission.completed
            );
            omitted_rows += usize::from(!append(&mut text, &row));
            ordered.extend(
                submission
                    .buffers
                    .iter()
                    .filter(|e| e.device == device)
                    .map(|e| ("submission_allocation", e.as_ref())),
            );
        }
    }
    ordered.extend(
        ledger
            .live
            .values()
            .chain(ledger.retired.iter().rev())
            .filter(|e| e.device == device)
            .map(|e| ("allocation", e.as_ref())),
    );
    for &(section, entry) in &ordered {
        omitted_rows += usize::from(!entry_text(&mut text, section, entry, fault));
    }
    // Sparse backing detail cannot consume the budget before allocation headers.
    for &(_, entry) in &ordered {
        if text.len() > OUTPUT_BYTES - 2048 {
            omitted_ranges += entry.sparse.len();
            continue;
        }
        for (index, &(offset, bytes, memory)) in entry.sparse.iter().enumerate() {
            let row = format!(
                " sparse identity={} owner={} recording={} submitted={} offset={offset:#x} bytes={bytes:#x} memory={memory:#x}\n",
                entry.identity, entry.owner, entry.recording, entry.submitted
            );
            if !append(&mut text, &row) {
                omitted_ranges += entry.sparse.len() - index;
                break;
            }
        }
    }
    let _ = writeln!(
        text,
        "OUTPUT_BOUND bytes_limit={OUTPUT_BYTES} omitted_metadata_rows={omitted_rows} omitted_sparse_range_rows={omitted_ranges} zero_bda_allocations_without_ownership={} ; per-entry sparse_allocations minus sparse_ranges_captured counts uncaptured backing ranges",
        ledger.zero_addresses
    );
    text
}

pub(in crate::gpu) fn persist_fault(device: &ash::Device, fault: Option<u64>) {
    let Some(path) = std::env::var_os("ZELDA_HOST_BDA_LEDGER") else {
        return;
    };
    let evidence = snapshot(device.handle().as_raw(), fault);
    use std::io::Write;
    let result = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .and_then(|mut file| {
            file.write_all(evidence.as_bytes())?;
            file.sync_data()
        });
    match result {
        Ok(()) => eprintln!(
            "vk host BDA fault ledger persisted path={path:?} bytes={}",
            evidence.len()
        ),
        Err(error) => eprintln!("vk host BDA fault ledger WRITE FAILED path={path:?}: {error}"),
    }
}
