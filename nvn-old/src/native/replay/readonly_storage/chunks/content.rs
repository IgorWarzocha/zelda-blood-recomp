//! Bounded candidate selection; only full original byte equality proves reuse.
use super::Error;
use std::{
    collections::{HashMap, hash_map::DefaultHasher},
    hash::Hasher,
};

const CANDIDATES: usize = 4;
const SAMPLES: usize = 16;
const SAMPLE_BYTES: usize = 16;

#[derive(Clone, Copy)]
pub(super) struct Key {
    pub(super) sampled: u64,
    full: Option<u64>,
}

enum Bucket {
    Sampled(Vec<u64>),
    Full {
        hashes: HashMap<u64, Vec<u64>>,
        keys: HashMap<u64, u64>,
    },
}

#[derive(Default)]
pub(super) struct Content {
    buckets: HashMap<u64, Bucket>,
    entries: usize,
    promoted: usize,
    lookups: u64,
    sampled_lookups: u64,
    full_hash_lookups: u64,
    sampled_bytes: u64,
    full_hash_bytes: u64,
    comparisons: u64,
    promotions: u64,
}

impl Content {
    pub(super) fn lookup<'a>(
        &mut self,
        bytes: &[u8],
        mut original: impl FnMut(u64) -> Result<&'a [u8], Error>,
    ) -> Result<(Key, Option<u64>), Error> {
        let (sampled, read) = fingerprint(bytes);
        self.lookups += 1;
        self.sampled_bytes += read as u64;
        let mut key = Key {
            sampled,
            full: None,
        };
        let candidates = match self.buckets.get(&sampled) {
            Some(Bucket::Full { hashes, .. }) => {
                let hash = full_hash(bytes);
                key.full = Some(hash);
                self.full_hash_lookups += 1;
                self.full_hash_bytes += bytes.len() as u64;
                hashes.get(&hash).map(Vec::as_slice).unwrap_or_default()
            }
            bucket => {
                self.sampled_lookups += 1;
                match bucket {
                    Some(Bucket::Sampled(ids)) => ids.as_slice(),
                    _ => &[],
                }
            }
        };
        let mut found = None;
        for &id in candidates {
            self.comparisons += 1;
            if original(id)? == bytes {
                found = Some(id);
                break;
            }
        }
        self.report();
        Ok((key, found))
    }

    pub(super) fn insert<'a>(
        &mut self,
        key: Key,
        id: u64,
        bytes: &[u8],
        mut original: impl FnMut(u64) -> Result<&'a [u8], Error>,
    ) -> Result<(), Error> {
        let bucket = self
            .buckets
            .entry(key.sampled)
            .or_insert_with(|| Bucket::Sampled(Vec::new()));
        if let Bucket::Sampled(ids) = bucket
            && ids.len() == CANDIDATES
        {
            // Once a sampled key is ambiguous, retain the original full-hash
            // lookup until its last entry retires. No repeated promotion work.
            let mut hashes: HashMap<u64, Vec<u64>> = HashMap::new();
            let mut keys = HashMap::new();
            for &old in ids.iter() {
                let value = original(old)?;
                let hash = full_hash(value);
                self.full_hash_bytes += value.len() as u64;
                hashes.entry(hash).or_default().push(old);
                keys.insert(old, hash);
            }
            *bucket = Bucket::Full { hashes, keys };
            self.promotions += 1;
            self.promoted += 1;
        }
        match bucket {
            Bucket::Sampled(ids) => ids.push(id),
            Bucket::Full { hashes, keys } => {
                let hash = key.full.unwrap_or_else(|| {
                    self.full_hash_bytes += bytes.len() as u64;
                    full_hash(bytes)
                });
                hashes.entry(hash).or_default().push(id);
                keys.insert(id, hash);
            }
        }
        self.entries += 1;
        Ok(())
    }

    pub(super) fn remove(&mut self, sampled: u64, id: u64) {
        let bucket = self
            .buckets
            .get_mut(&sampled)
            .expect("chunk content retained");
        let empty = match bucket {
            Bucket::Sampled(ids) => {
                ids.retain(|&entry| entry != id);
                ids.is_empty()
            }
            Bucket::Full { hashes, keys } => {
                let hash = keys.remove(&id).expect("full chunk key retained");
                let ids = hashes
                    .get_mut(&hash)
                    .expect("full chunk candidates retained");
                ids.retain(|&entry| entry != id);
                if ids.is_empty() {
                    hashes.remove(&hash);
                }
                keys.is_empty()
            }
        };
        if empty {
            if matches!(bucket, Bucket::Full { .. }) {
                self.promoted -= 1;
            }
            self.buckets.remove(&sampled);
        }
        self.entries -= 1;
    }

    fn report(&self) {
        if self.lookups.is_power_of_two() {
            eprintln!(
                "nvn: immutable chunk lookup lookups={} sampled_lookups={} full_hash_lookups={} sampled_bytes={} full_hash_bytes={} comparisons={} promotions={} entries={} promoted_buckets={}; candidate selection only, content hits compare complete original bytes, no source authority or completion inferred",
                self.lookups,
                self.sampled_lookups,
                self.full_hash_lookups,
                self.sampled_bytes,
                self.full_hash_bytes,
                self.comparisons,
                self.promotions,
                self.entries,
                self.promoted,
            );
        }
    }
}

fn fingerprint(bytes: &[u8]) -> (u64, usize) {
    let mut hash = DefaultHasher::new();
    hash.write_usize(bytes.len());
    let read = if bytes.len() <= SAMPLES * SAMPLE_BYTES {
        hash.write(bytes);
        bytes.len()
    } else {
        let span = bytes.len() - SAMPLE_BYTES;
        for index in 0..SAMPLES {
            // This form cannot overflow even for a very large valid slice.
            let start =
                span / (SAMPLES - 1) * index + (span % (SAMPLES - 1)) * index / (SAMPLES - 1);
            hash.write(&bytes[start..start + SAMPLE_BYTES]);
        }
        SAMPLES * SAMPLE_BYTES
    };
    (hash.finish(), read)
}

fn full_hash(bytes: &[u8]) -> u64 {
    let mut hash = DefaultHasher::new();
    hash.write(bytes);
    hash.finish()
}
