//! One immutable canonical capture per physical source, shared by TIC views.
//! Weak metadata never pins payloads after canonical-shadow reclamation.
use super::*;
use crate::native::DeviceSession;
use crate::native::replay::comparison::Comparison;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Weak};

const MAX_CAPTURE_ATTEMPTS: usize = 3;

enum CopyKind {
    Source,
    Baseline,
    PaddingIndependent(PaddingBoundary),
}

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
struct Key(u64, u64, u64, u64, Option<u64>);
impl From<Span> for Key {
    fn from(s: Span) -> Self {
        Self(s.serial, s.offset, s.size, s.storage_size, s.cpu_address)
    }
}

#[derive(Clone)]
struct Entry {
    proof: Proof,
    canonical_version: Option<crate::native::virtual_pool::CanonicalWitness>,
    bytes: Weak<Vec<u8>>,
    last_use: u64,
}

#[derive(Default)]
pub(in crate::native::replay::textures) struct Captures {
    entries: HashMap<Key, Entry>,
    oldest: BTreeMap<u64, Key>,
    uses: u64,
    reused: u64,
    reads: u64,
    read_bytes: u64,
    equal_refreshes: u64,
    shared_absent: u64,
    shared_changed: u64,
    shared_expired: u64,
    evictions: u64,
    proof_missing: u64,
    proof_mapping: u64,
    proof_gpu: u64,
    proof_cpu: u64,
    upload_checks: u64,
    upload_skips: u64,
    interval_retries: u64,
    interval_recoveries: u64,
}

pub(in crate::native::replay::textures) struct Snapshot {
    pub(in crate::native::replay::textures) proof: Option<Proof>,
    pub(in crate::native::replay::textures) bytes: Arc<Vec<u8>>,
}

impl Captures {
    fn remember(
        &mut self,
        key: Key,
        proof: Proof,
        canonical_version: Option<crate::native::virtual_pool::CanonicalWitness>,
        bytes: &Arc<Vec<u8>>,
    ) {
        if let Some(previous) = self.entries.remove(&key) {
            self.oldest.remove(&previous.last_use);
        }
        // Bound weak metadata without scanning every live entry or dropping
        // the entire working set when all 4096 payloads remain resident.
        if self.entries.len() >= 4096 {
            let (_, victim) = self.oldest.pop_first().expect("capture recency index");
            self.entries.remove(&victim);
            self.evictions += 1;
        }
        self.oldest.insert(self.uses, key);
        self.entries.insert(
            key,
            Entry {
                proof,
                canonical_version,
                bytes: Arc::downgrade(bytes),
                last_use: self.uses,
            },
        );
    }
    pub(super) fn proof_miss(&mut self, previous: Option<&Proof>, backing: Span, version: u64) {
        match previous {
            None => self.proof_missing += 1,
            Some(old) if Key::from(old.backing) != Key::from(backing) => self.proof_mapping += 1,
            Some(old) if old.gpu_version != version => self.proof_gpu += 1,
            Some(_) => self.proof_cpu += 1,
        }
    }
    pub(in crate::native::replay::textures) fn upload(&mut self, skipped: bool) {
        self.upload_checks += 1;
        self.upload_skips += u64::from(skipped);
        if self.upload_checks.is_power_of_two() {
            eprintln!(
                "nvn: texture source upload_checks={} generation_identity_skips={}; changed sources retain ordinary uploads",
                self.upload_checks, self.upload_skips
            );
        }
    }
    fn interval_retry(&mut self, backing: Span, address: u64, attempt: usize) {
        self.interval_retries += 1;
        if self.interval_retries.is_power_of_two() {
            eprintln!(
                "nvn: texture source capture retry count={} address={address:#x} size={} backing={} cpu_address={:?} rejected_attempt={attempt}/{MAX_CAPTURE_ATTEMPTS}; CPU stamp changed, GPU/canonical/mapping unchanged, tentative bytes discarded",
                self.interval_retries, backing.size, backing.serial, backing.cpu_address,
            );
        }
    }
    fn interval_recovered(&mut self, backing: Span, address: u64, attempts: usize) {
        self.interval_recoveries += 1;
        if self.interval_recoveries.is_power_of_two() {
            eprintln!(
                "nvn: texture source capture recovered count={} address={address:#x} size={} backing={} attempts={attempts}/{MAX_CAPTURE_ATTEMPTS}; fresh CPU/GPU/canonical/mapping interval qualified before cache or upload",
                self.interval_recoveries, backing.size, backing.serial,
            );
        }
    }
    fn record(&mut self, reused: bool, bytes: u64, equal: bool) {
        self.uses += 1;
        self.reused += u64::from(reused);
        self.reads += u64::from(!reused);
        self.read_bytes += if reused { 0 } else { bytes };
        self.equal_refreshes += u64::from(equal);
        if self.uses.is_power_of_two() {
            eprintln!(
                "nvn: immutable texture captures uses={} reused={} reads={} read_bytes={} equal_refreshes={} entries={} local_proof_misses=[missing:{},mapping:{},gpu:{},cpu:{}] shared_misses=[absent:{},changed:{},expired:{}] metadata_evictions={}; physical/CPU/GPU proofs retained, weak payload ownership, changed sources still uploaded",
                self.uses,
                self.reused,
                self.reads,
                self.read_bytes,
                self.equal_refreshes,
                self.entries.len(),
                self.proof_missing,
                self.proof_mapping,
                self.proof_gpu,
                self.proof_cpu,
                self.shared_absent,
                self.shared_changed,
                self.shared_expired,
                self.evictions
            );
        }
    }
}

impl Executor {
    pub(in crate::native::replay::textures) fn capture_texture_source(
        &mut self,
        runtime: &DeviceSession,
        address: u64,
        size: u64,
        baseline: Comparison,
    ) -> Result<Snapshot, Error> {
        self.capture_texture_bytes(runtime, address, size, baseline, CopyKind::Source)
    }

    pub(in crate::native::replay::textures) fn capture_texture_baseline(
        &mut self,
        runtime: &DeviceSession,
        address: u64,
        size: u64,
        baseline: Comparison,
    ) -> Result<Snapshot, Error> {
        self.capture_texture_bytes(runtime, address, size, baseline, CopyKind::Baseline)
    }

    pub(super) fn capture_padding_independent_bytes(
        &mut self,
        runtime: &DeviceSession,
        address: u64,
        size: u64,
        baseline: Comparison,
        boundary: PaddingBoundary,
    ) -> Result<Snapshot, Error> {
        self.capture_texture_bytes(
            runtime,
            address,
            size,
            baseline,
            CopyKind::PaddingIndependent(boundary),
        )
    }

    fn capture_texture_bytes(
        &mut self,
        runtime: &DeviceSession,
        address: u64,
        size: u64,
        baseline: Comparison,
        kind: CopyKind,
    ) -> Result<Snapshot, Error> {
        let started = platform::frame_trace::event_enabled("texture_capture")
            .then(platform::frame_trace::now_ns);
        self.sync_source_observation(runtime);
        let length = usize::try_from(size).map_err(|_| Error::Argument)?;
        let (spans, mapping) = {
            let catalog = runtime.pool_catalog()?;
            (
                catalog.spans(address, size)?,
                catalog.mapping_version(&[(address, size)])?,
            )
        };
        runtime.counter_span_dependency(&spans)?;
        let [backing] = spans.as_slice() else {
            if matches!(kind, CopyKind::PaddingIndependent(_)) {
                return Err(
                    Error::Argument.context("texture padding capture lost contiguous mapping")
                );
            }
            let snapshot = Snapshot {
                proof: None,
                bytes: Arc::new(runtime.gpu_read(address, length)?),
            };
            self.trace_capture(started, None, size, "split");
            return Ok(snapshot);
        };
        if let CopyKind::PaddingIndependent(boundary) = &kind {
            boundary.validate(*backing, mapping)?;
        }
        let version =
            runtime.texture_source_version(backing.serial, backing.offset, backing.size)?;
        let key = Key::from(*backing);
        let canonical_version = runtime.physical_canonical_witness(*backing)?;
        let previous = self.memory.cache.captures.entries.get(&key).cloned();
        if let Some(previous) = &previous {
            // A pending private GPU write does not mutate canonical CPU bytes.
            // Only the conflict witness may ignore that version: its original
            // CPU stamp still rejects native/host/ABA and canonical stores.
            // Device-only canonical bytes have a separate lock-coupled mutation
            // witness. It proves baseline contents only, never GPU lineage.
            let canonical_stable =
                canonical_version.is_some() && canonical_version == previous.canonical_version;
            let expected = if matches!(kind, CopyKind::Baseline)
                && (backing.cpu_address.is_some() || canonical_stable)
            {
                previous.proof.gpu_version
            } else {
                version
            };
            if (backing.cpu_address.is_some() || canonical_stable)
                && previous.proof.unchanged(
                    runtime,
                    *backing,
                    expected,
                    &mut self.source_observation,
                )?
            {
                if let Some(bytes) = previous.bytes.upgrade() {
                    self.memory.cache.captures.remember(
                        key,
                        previous.proof.clone(),
                        canonical_version,
                        &bytes,
                    );
                    self.memory.cache.captures.record(true, size, false);
                    self.trace_capture(started, Some(*backing), size, "reuse");
                    return Ok(Snapshot {
                        proof: Some(previous.proof.clone()),
                        bytes,
                    });
                }
                self.memory.cache.captures.shared_expired += 1;
            } else {
                self.memory.cache.captures.shared_changed += 1;
            }
        } else {
            self.memory.cache.captures.shared_absent += 1;
        }
        // Reuse may consult the period's first-touch observation. A NEW read
        // needs a fresh acquisition stamp and a second fresh closing scan.
        // Page-level CPU observations may include neighbouring/equal stores.
        // Retry only the uncommitted copy, never the consuming guest command.
        let mut attempt = 0;
        let (proof, bytes) = loop {
            attempt += 1;
            let proof = Proof::acquire(runtime, *backing, version)?;
            if attempt > 1 && proof.is_none() {
                return Err(Error::ConcurrentWrite {
                    address,
                    size: length,
                }
                .context(format!(
                    "texture source capture retry lost CPU observation backing={} attempt={attempt}/{MAX_CAPTURE_ATTEMPTS}",
                    backing.serial,
                )));
            }
            let bytes = runtime.gpu_read(address, length)?;
            if let Some(proof) = &proof {
                let stable = match &proof.stamp {
                    Some(stamp) => runtime
                        .shared
                        .memory
                        .lock()
                        .map_err(|_| Error::Argument)?
                        .cpu_write_unchanged(stamp)
                        .map_err(|_| Error::Argument)?,
                    None => true,
                };
                let current_version =
                    runtime.texture_source_version(backing.serial, backing.offset, backing.size)?;
                let canonical_after = runtime.physical_canonical_witness(*backing)?;
                let mapping_after = runtime
                    .pool_catalog()?
                    .mapping_version(&[(address, size)])?;
                let identity_stable = current_version == version
                    && canonical_after == canonical_version
                    && mapping_after == mapping;
                if !stable || !identity_stable {
                    if matches!(kind, CopyKind::PaddingIndependent(_)) && mapping_after == mapping {
                        // This exclusive renderer loan admitted all actual
                        // sampled texels before the physical backing read.
                        // Completion can still publish independent padding.
                        // Use the locked read for this upload only: a raced
                        // envelope proves no stable complete capture.
                        break (None, bytes);
                    }
                    if !stable && identity_stable && attempt < MAX_CAPTURE_ATTEMPTS {
                        // These bytes never become a cache entry or an upload.
                        // The next iteration rereads under a new exact stamp.
                        self.memory
                            .cache
                            .captures
                            .interval_retry(*backing, address, attempt);
                        continue;
                    }
                    return Err(Error::ConcurrentWrite {
                        address,
                        size: length,
                    }
                    .context(format!(
                        "texture source capture interval changed cpu_stable={stable} gpu_version={version}->{current_version} canonical={canonical_version:?}->{canonical_after:?} mapping={mapping}->{mapping_after} backing={} attempts={attempt}/{MAX_CAPTURE_ATTEMPTS}",
                        backing.serial,
                    )));
                }
            }
            if attempt > 1 {
                self.memory
                    .cache
                    .captures
                    .interval_recovered(*backing, address, attempt);
            }
            break (proof, bytes);
        };
        // Equal-value/ABA writes are not CPU ownership proofs. A fresh exact
        // read can nevertheless prove identical image contents, once for all
        // views, while retaining the NEW write proof for this capture.
        let old = previous.and_then(|entry| entry.bytes.upgrade());
        let (bytes, equal) = if let Some(old) = old.filter(|old| old.as_slice() == bytes.as_slice())
        {
            (old, true)
        } else if baseline.len() == bytes.len() && baseline.as_slice() == bytes.as_slice() {
            (baseline.flat(), true)
        } else {
            (Arc::new(bytes), false)
        };
        if let Some(proof) = &proof {
            self.memory
                .cache
                .captures
                .remember(key, proof.clone(), canonical_version, &bytes);
        }
        self.memory.cache.captures.record(false, size, equal);
        self.trace_capture(
            started,
            Some(*backing),
            size,
            if equal { "equal" } else { "read" },
        );
        Ok(Snapshot { proof, bytes })
    }

    fn trace_capture(&self, started: Option<u64>, span: Option<Span>, bytes: u64, route: &str) {
        let Some(started) = started else { return };
        let ns = platform::frame_trace::now_ns().saturating_sub(started);
        let backing = span.map(|s| (s.serial, s.offset, s.size, s.cpu_address.is_some()));
        platform::frame_trace::event(
            "texture_capture",
            format_args!(
                "command={:?} backing={backing:?} bytes={bytes} service_ns={ns} route={route}",
                self.command_cursor
            ),
        );
    }
}
