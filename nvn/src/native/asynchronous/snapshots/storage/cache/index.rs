//! Physical interval lookup and envelope retirement, without registry-wide scans.
use super::{Payload, SOURCE_BYTES, SOURCE_ENTRIES, Source};
use std::collections::{BTreeMap, BTreeSet, HashMap};

type Key = (u64, u64);

#[derive(Default)]
struct Envelope {
    keys: BTreeSet<Key>,
    bytes: usize,
    age: u64,
}

#[derive(Default)]
pub(super) struct Registry {
    entries: BTreeMap<Key, Source>,
    oldest: BTreeSet<(u64, usize)>,
    envelopes: HashMap<usize, Envelope>,
    retained_bytes: usize,
    clock: u64,
    slot_evictions: u64,
    byte_evictions: u64,
}

impl Registry {
    pub(super) fn charge(&self) -> usize {
        self.retained_bytes
    }

    pub(super) fn pressure(&self) -> (usize, u64, u64) {
        (self.entries.len(), self.slot_evictions, self.byte_evictions)
    }

    pub(super) fn begin_access(&mut self) -> u64 {
        self.clock = self.clock.checked_add(1).expect("CPU source age exhausted");
        self.clock
    }

    pub(super) fn touch(&mut self, identity: usize, age: u64) {
        if let Some(envelope) = self.envelopes.get_mut(&identity)
            && envelope.age < age
        {
            assert!(self.oldest.remove(&(envelope.age, identity)));
            envelope.age = age;
            assert!(self.oldest.insert((age, identity)));
        }
    }

    fn overlapping_keys(&self, serial: u64, start: u64, end: u64) -> Vec<Key> {
        if start >= end {
            return Vec::new();
        }
        let mut keys = Vec::new();
        if let Some((&key, _)) = self
            .entries
            .range(..(serial, start))
            .next_back()
            .filter(|(key, source)| key.0 == serial && source.offset + source.size as u64 > start)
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
                let source = &self.entries[&key];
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
            assert!(self.oldest.insert((age, identity)));
            Envelope {
                keys: BTreeSet::new(),
                bytes,
                age,
            }
        });
        assert!(envelope.keys.insert(key));
        assert!(self.entries.insert(key, source).is_none());
    }

    fn remove(&mut self, key: Key) -> (Source, u64) {
        let source = self.entries.remove(&key).expect("indexed CPU source");
        self.retained_bytes -= Self::metadata_bytes(&source);
        let identity = source.identity();
        let envelope = self
            .envelopes
            .get_mut(&identity)
            .expect("CPU source envelope");
        assert!(envelope.keys.remove(&key));
        let age = envelope.age;
        if envelope.keys.is_empty() {
            self.retained_bytes -= envelope.bytes;
            self.envelopes.remove(&identity);
            assert!(self.oldest.remove(&(age, identity)));
        }
        (source, age)
    }

    pub(super) fn insert(&mut self, source: Source, age: u64) {
        let serial = source.serial;
        let start = source.offset;
        let end = start + source.size as u64;
        for key in self.overlapping_keys(serial, start, end) {
            let (previous, original_age) = self.remove(key);
            let previous_end = previous.offset + previous.size as u64;
            if previous.offset < start {
                self.add(previous.clip(previous.offset, start), original_age);
            }
            if previous_end > end {
                self.add(previous.clip(end, previous_end), original_age);
            }
        }
        let identity = source.identity();
        self.add(source, age);
        self.touch(identity, age);
    }

    pub(super) fn prune(&mut self) {
        while self.entries.len() > SOURCE_ENTRIES || self.retained_bytes > SOURCE_BYTES {
            let &(_, identity) = self.oldest.first().expect("over-budget CPU sources");
            if self.retained_bytes > SOURCE_BYTES {
                // Reclaim the actual charged allocation, not successive tiny
                // slices that cannot individually release any payload bytes.
                self.byte_evictions += 1;
                let keys: Vec<_> = self.envelopes[&identity].keys.iter().copied().collect();
                for key in keys {
                    self.remove(key);
                }
            } else {
                // Slot pressure is independent of payload pressure. Do not
                // drop the rest of a useful allocation to reclaim one slot.
                self.slot_evictions += 1;
                let key = *self.envelopes[&identity]
                    .keys
                    .first()
                    .expect("nonempty envelope");
                self.remove(key);
            }
        }
    }
}
