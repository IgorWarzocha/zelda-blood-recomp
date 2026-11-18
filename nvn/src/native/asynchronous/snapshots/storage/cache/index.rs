//! Physical interval lookup and envelope retirement, without registry-wide scans.
use super::{Payload, SOURCE_BYTES, SOURCE_ENTRIES, Source};
use std::collections::{BTreeMap, BTreeSet, HashMap};

type Key = (u64, u64);

struct Entry {
    source: Source,
    age: u64,
}

#[derive(Default)]
struct Envelope {
    keys: BTreeSet<Key>,
    bytes: usize,
}

#[derive(Default)]
pub(super) struct Registry {
    entries: BTreeMap<Key, Entry>,
    oldest: BTreeSet<(u64, Key)>,
    envelopes: HashMap<usize, Envelope>,
    retained_bytes: usize,
    clock: u64,
}

impl Registry {
    pub(super) fn charge(&self) -> usize {
        self.retained_bytes
    }

    fn overlapping_keys(&self, serial: u64, start: u64, end: u64) -> Vec<Key> {
        if start >= end {
            return Vec::new();
        }
        let mut keys = Vec::new();
        if let Some((&key, _)) =
            self.entries
                .range(..(serial, start))
                .next_back()
                .filter(|(key, entry)| {
                    key.0 == serial && entry.source.offset + entry.source.size as u64 > start
                })
        {
            keys.push(key);
        }
        keys.extend(
            self.entries
                .range((serial, start)..(serial, end))
                .map(|(&key, _)| key),
        );
        keys
    }

    pub(super) fn overlapping(&self, serial: u64, start: u64, end: u64) -> Vec<Source> {
        self.overlapping_keys(serial, start, end)
            .into_iter()
            .map(|key| {
                let source = &self.entries[&key].source;
                source.clip(
                    start.max(source.offset),
                    end.min(source.offset + source.size as u64),
                )
            })
            .collect()
    }

    fn metadata_bytes(source: &Source) -> usize {
        source.changed.capacity() * std::mem::size_of::<std::ops::Range<usize>>()
    }

    fn add(&mut self, source: Source, age: u64) {
        let key = (source.serial, source.offset);
        let identity = source.identity();
        self.retained_bytes += Self::metadata_bytes(&source);
        let envelope = self.envelopes.entry(identity).or_insert_with(|| {
            let bytes = match &source.payload {
                Payload::Retained(bytes) => bytes.capacity(),
                Payload::Queued(_) => 0,
            };
            self.retained_bytes += bytes;
            Envelope {
                keys: BTreeSet::new(),
                bytes,
            }
        });
        assert!(envelope.keys.insert(key));
        assert!(self.oldest.insert((age, key)));
        assert!(self.entries.insert(key, Entry { source, age }).is_none());
    }

    fn remove(&mut self, key: Key) -> Entry {
        let entry = self.entries.remove(&key).expect("indexed CPU source");
        assert!(self.oldest.remove(&(entry.age, key)));
        self.retained_bytes -= Self::metadata_bytes(&entry.source);
        let identity = entry.source.identity();
        let envelope = self
            .envelopes
            .get_mut(&identity)
            .expect("CPU source envelope");
        assert!(envelope.keys.remove(&key));
        if envelope.keys.is_empty() {
            self.retained_bytes -= envelope.bytes;
            self.envelopes.remove(&identity);
        }
        entry
    }

    pub(super) fn insert(&mut self, source: Source) {
        let serial = source.serial;
        let start = source.offset;
        let end = start + source.size as u64;
        for key in self.overlapping_keys(serial, start, end) {
            let old = self.remove(key);
            let previous = old.source;
            let previous_end = previous.offset + previous.size as u64;
            if previous.offset < start {
                self.add(previous.clip(previous.offset, start), old.age);
            }
            if previous_end > end {
                self.add(previous.clip(end, previous_end), old.age);
            }
        }
        self.clock = self.clock.checked_add(1).expect("CPU source age exhausted");
        self.add(source, self.clock);
        while self.entries.len() > SOURCE_ENTRIES || self.retained_bytes > SOURCE_BYTES {
            let &(_, key) = self.oldest.first().expect("over-budget CPU sources");
            let identity = self.entries[&key].source.identity();
            // All slices share the allocation's lifetime and budget charge.
            let keys: Vec<_> = self.envelopes[&identity].keys.iter().copied().collect();
            for key in keys {
                self.remove(key);
            }
        }
    }
}
