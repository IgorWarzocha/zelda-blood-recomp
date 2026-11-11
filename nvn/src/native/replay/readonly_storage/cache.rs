//! Exact input witnesses own native residency; eviction is not physical release.
use super::CapturedInputPart;
use std::{
    collections::{HashMap, VecDeque},
    ops::Range,
    sync::Arc,
};
const BYTES: u64 = 128 * 1024 * 1024;
const ENTRIES: usize = 4096;

#[derive(Clone)]
pub(super) struct Source {
    pub bytes: Arc<Vec<u8>>,
    pub offset: usize,
    pub size: usize,
    pub output: Range<u64>,
}

impl Source {
    pub(super) fn from_part(part: &CapturedInputPart) -> Self {
        Self {
            bytes: part.bytes.clone(),
            offset: part.offset,
            size: (part.output.end - part.output.start) as usize,
            output: part.output.clone(),
        }
    }
    fn same_bytes(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.bytes, &other.bytes)
            && self.offset == other.offset
            && self.size == other.size
    }
}

pub(super) enum Key {
    Source(Source),
    Mixed {
        address: u64,
        size: u64,
        cpu: Vec<Source>,
        gpu: Vec<(Range<u64>, (u64, u64, u64))>,
        versions: Vec<(u64, u64, u64, u64)>,
        owners: Vec<Range<u64>>,
    },
}

impl Key {
    fn host_sources(&self) -> Vec<(usize, usize)> {
        let sources = match self {
            Self::Source(s) => std::slice::from_ref(s),
            Self::Mixed { cpu, .. } => cpu.as_slice(),
        };
        let mut allocations: Vec<_> = sources
            .iter()
            .map(|s| (Arc::as_ptr(&s.bytes) as usize, s.bytes.len()))
            .collect();
        allocations.sort_unstable_by_key(|p| p.0);
        allocations.dedup_by_key(|p| p.0);
        allocations
    }

    fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Source(a), Self::Source(b)) => a.same_bytes(b),
            (
                Self::Mixed {
                    address: a,
                    size: az,
                    cpu: ac,
                    gpu: ag,
                    versions: av,
                    owners: ao,
                },
                Self::Mixed {
                    address: b,
                    size: bz,
                    cpu: bc,
                    gpu: bg,
                    versions: bv,
                    owners: bo,
                },
            ) => {
                a == b
                    && az == bz
                    && ag == bg
                    && av == bv
                    && ao == bo
                    && ac.len() == bc.len()
                    && ac
                        .iter()
                        .zip(bc)
                        .all(|(a, b)| a.output == b.output && a.same_bytes(b))
            }
            _ => false,
        }
    }
}

struct Entry {
    key: Key,
    buffer: u64,
    bytes: u64,
    host: Vec<(usize, usize)>,
}
#[derive(Default)]
pub(in crate::native::replay) struct Cache {
    entries: VecDeque<Entry>,
    bytes: u64,
    host_uses: HashMap<usize, (usize, usize)>,
    host_bytes: u64,
    pub(super) hits: u64,
    pub(super) uploads: u64,
    pub(super) upload_bytes: u64,
    pub(super) compositions: u64,
    pub(super) uncached: u64,
    pub(super) gpu_only: u64,
}

impl Cache {
    pub(super) fn get(&mut self, key: &Key) -> Option<u64> {
        let index = self.entries.iter().rposition(|e| e.key.same(key))?;
        let entry = self.entries.remove(index)?;
        let id = entry.buffer;
        self.entries.push_back(entry);
        self.hits += 1;
        if self.hits.is_power_of_two() {
            eprintln!(
                "nvn: queued input native_hits={} cpu_uploads={} cpu_upload_bytes={} gpu_compositions={} uncached_compositions={} canonical_gpu_only={}",
                self.hits,
                self.uploads,
                self.upload_bytes,
                self.compositions,
                self.uncached,
                self.gpu_only
            );
        }
        Some(id)
    }

    pub(super) fn insert(&mut self, key: Key, buffer: u64, bytes: u64, transients: &mut Vec<u64>) {
        let host = key.host_sources();
        if bytes > BYTES || host.iter().map(|p| p.1 as u64).sum::<u64>() > BYTES {
            transients.push(buffer);
            return;
        }
        loop {
            let extra_host: u64 = host
                .iter()
                .filter(|p| !self.host_uses.contains_key(&p.0))
                .map(|p| p.1 as u64)
                .sum();
            if self.bytes + bytes <= BYTES
                && self.host_bytes + extra_host <= BYTES
                && self.entries.len() < ENTRIES
            {
                break;
            }
            let Some(entry) = self.entries.pop_front() else {
                break;
            };
            self.bytes -= entry.bytes;
            for (identity, _) in entry.host {
                if let Some((uses, size)) = self.host_uses.get_mut(&identity) {
                    *uses -= 1;
                    if *uses == 0 {
                        self.host_bytes -= *size as u64;
                        self.host_uses.remove(&identity);
                    }
                }
            }
            // Another prepared descriptor can already name this ID. Body-end
            // retirement records those consumers before Vulkan physical release.
            transients.push(entry.buffer);
        }
        self.bytes += bytes;
        for &(identity, size) in &host {
            let entry = self.host_uses.entry(identity).or_insert_with(|| {
                self.host_bytes += size as u64;
                (0, size)
            });
            entry.0 += 1;
        }
        self.entries.push_back(Entry {
            key,
            buffer,
            bytes,
            host,
        });
    }
}
