//! Actual resource transfers; paired cycles require a captured content proof.
use crate::native::DeviceSession;
use std::{
    collections::BTreeSet,
    sync::{Mutex, OnceLock},
    time::Instant,
};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(in crate::native::replay::textures) struct Content {
    pub serial: u64,
    pub offset: u64,
    pub size: u64,
    pub version: u64,
}

#[derive(Clone, Copy, Default)]
struct Counts {
    readbacks: u64,
    read_bytes: u64,
    uploads: u64,
    upload_bytes: u64,
    resident: u64,
    resident_bytes: u64,
    paired: u64,
    paired_bytes: u64,
}

impl Counts {
    fn add(&mut self, other: Self) {
        self.readbacks += other.readbacks;
        self.read_bytes += other.read_bytes;
        self.uploads += other.uploads;
        self.upload_bytes += other.upload_bytes;
        self.resident += other.resident;
        self.resident_bytes += other.resident_bytes;
        self.paired += other.paired;
        self.paired_bytes += other.paired_bytes;
    }

    fn delta(self, old: Self) -> Self {
        Self {
            readbacks: self.readbacks - old.readbacks,
            read_bytes: self.read_bytes - old.read_bytes,
            uploads: self.uploads - old.uploads,
            upload_bytes: self.upload_bytes - old.upload_bytes,
            resident: self.resident - old.resident,
            resident_bytes: self.resident_bytes - old.resident_bytes,
            paired: self.paired - old.paired,
            paired_bytes: self.paired_bytes - old.paired_bytes,
        }
    }
}

#[derive(Clone, Copy)]
enum Phase {
    Recorded(vk::Recorded),
    Submitted(vk::Submitted),
}

struct Pending {
    phase: Phase,
    counts: Counts,
}

struct Traffic {
    counts: Counts,
    emitted: Counts,
    last: Instant,
    materialized: BTreeSet<Content>,
    pending: Vec<Pending>,
    omitted: u64,
}

impl Traffic {
    fn retain(&mut self, phase: Phase, counts: Counts) {
        if self.pending.len() == 65536 {
            self.omitted += 1;
        } else {
            self.pending.push(Pending { phase, counts });
        }
    }

    fn report(&mut self) {
        let ms = self.last.elapsed().as_millis();
        if ms < 5000 {
            return;
        }
        let d = self.counts.delta(self.emitted);
        let c = self.counts;
        eprintln!(
            "nvn.resource_traffic interval_ms={ms} completed_readbacks={} readback_bytes={} completed_source_uploads={} upload_bytes={} completed_resident_edges={} resident_bytes={} proven_completed_roundtrips={} roundtrip_bytes={} total_readbacks={} total_readback_bytes={} total_uploads={} total_upload_bytes={} total_resident_edges={} total_resident_bytes={} total_proven_roundtrips={} total_roundtrip_bytes={} untracked_records={}; readbacks=checked_canonical_buffer_and_image_tickets uploads=logical_texture_source_feeds_and_shadow_inputs GPU_chunk_feeds_are_not_CPU_staging resident=selected_image_to_buffer_edges paired=completed_device_only_materialization_followed_by_completed_same_captured_physical_content_version_CPU_upload; CPU_generated_uploads_are_not_roundtrips unmatched_transfers_are_not_paired",
            d.readbacks,
            d.read_bytes,
            d.uploads,
            d.upload_bytes,
            d.resident,
            d.resident_bytes,
            d.paired,
            d.paired_bytes,
            c.readbacks,
            c.read_bytes,
            c.uploads,
            c.upload_bytes,
            c.resident,
            c.resident_bytes,
            c.paired,
            c.paired_bytes,
            self.omitted
        );
        self.emitted = self.counts;
        self.last = Instant::now();
    }
}

fn update(f: impl FnOnce(&mut Traffic)) {
    static TRAFFIC: OnceLock<Mutex<Traffic>> = OnceLock::new();
    let mut state = TRAFFIC
        .get_or_init(|| {
            Mutex::new(Traffic {
                counts: Counts::default(),
                emitted: Counts::default(),
                last: Instant::now(),
                materialized: BTreeSet::new(),
                pending: Vec::new(),
                omitted: 0,
            })
        })
        .lock()
        .expect("resource traffic accounting poisoned");
    f(&mut state);
    state.report();
}

pub(in crate::native) fn readback(bytes: u64) {
    update(|s| {
        s.counts.readbacks += 1;
        s.counts.read_bytes += bytes;
    });
}

pub(in crate::native::replay::textures) fn materialized(
    runtime: &DeviceSession,
    address: u64,
    size: u64,
) {
    // Native-mapped CPU stores evade host mutation versions. Do not claim an
    // exact paired cycle for them without an unchanged native source witness.
    let Ok(spans) = runtime.gpu_spans(address, size) else {
        return;
    };
    let [span] = spans.as_slice() else {
        return;
    };
    if span.cpu_address.is_some() {
        return;
    }
    let Ok(version) = runtime.texture_source_version(span.serial, span.offset, size) else {
        return;
    };
    let content = Content {
        serial: span.serial,
        offset: span.offset,
        size,
        version,
    };
    update(|s| {
        s.materialized.insert(content);
        while s.materialized.len() > 512 {
            s.materialized.pop_first();
        }
    });
}

pub(in crate::native::replay::textures) fn uploaded(
    recorded: vk::Recorded,
    bytes: u64,
    content: Option<Content>,
    cpu_staged: bool,
) {
    update(|s| {
        let paired = content
            .filter(|key| cpu_staged && key.size == bytes)
            .is_some_and(|key| s.materialized.remove(&key));
        s.retain(
            Phase::Recorded(recorded),
            Counts {
                uploads: 1,
                upload_bytes: bytes,
                paired: u64::from(paired),
                paired_bytes: if paired { bytes } else { 0 },
                ..Counts::default()
            },
        );
    });
}

pub(in crate::native::replay::textures) fn resident_edge(recorded: vk::Recorded, bytes: u64) {
    update(|s| {
        s.retain(
            Phase::Recorded(recorded),
            Counts {
                resident: 1,
                resident_bytes: bytes,
                ..Counts::default()
            },
        );
    });
}

pub(in crate::native) fn submitted(batch: vk::SubmittedBatch) {
    update(|s| {
        for transfer in &mut s.pending {
            if let Phase::Recorded(recorded) = transfer.phase {
                if batch.covers(recorded) {
                    transfer.phase = Phase::Submitted(batch.submitted());
                }
            }
        }
    });
}

pub(in crate::native) fn shadow_uploads(submitted: vk::Submitted, copies: u64, bytes: u64) {
    update(|s| {
        s.retain(
            Phase::Submitted(submitted),
            Counts {
                uploads: copies,
                upload_bytes: bytes,
                ..Counts::default()
            },
        )
    });
}

pub(in crate::native) fn completed(completed: vk::Completed) {
    update(|s| {
        let mut finished = Counts::default();
        s.pending.retain(|p| {
            if matches!(p.phase, Phase::Submitted(token) if completed.covers(token)) {
                finished.add(p.counts);
                false
            } else {
                true
            }
        });
        s.counts.add(finished);
    });
}
