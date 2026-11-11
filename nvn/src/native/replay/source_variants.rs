//! Exact live-answer residency, not masked artifact identity or shader policy.
use std::collections::{HashMap, VecDeque};
use std::hash::Hash;

const PER_PROGRAM: usize = 16;
const MAX_ENTRIES: usize = 2048;
const MAX_SPIRV_BYTES: usize = 256 * 1024 * 1024;

struct Entry<V> {
    answers: shader::Answers,
    value: V,
    bytes: usize,
    used: u64,
}

pub(super) struct Variants<K, V> {
    programs: HashMap<K, VecDeque<Entry<V>>>,
    entries: usize,
    bytes: usize,
    clock: u64,
    requests: u64,
    hits: u64,
    revisited: u64,
}

impl<K, V> Default for Variants<K, V> {
    fn default() -> Self {
        Self {
            programs: HashMap::new(),
            entries: 0,
            bytes: 0,
            clock: 0,
            requests: 0,
            hits: 0,
            revisited: 0,
        }
    }
}

impl<K: Eq + Hash + Copy, V: Clone> Variants<K, V> {
    pub(super) fn get(&mut self, kind: &str, key: K, answers: &shader::Answers) -> Option<V> {
        self.clock = self.clock.saturating_add(1);
        self.requests += 1;
        let result = self.programs.get_mut(&key).and_then(|variants| {
            let index = variants
                .iter()
                .position(|entry| entry.answers == *answers)?;
            self.revisited += u64::from(index + 1 != variants.len());
            let mut entry = variants.remove(index)?;
            entry.used = self.clock;
            let value = entry.value.clone();
            variants.push_back(entry);
            Some(value)
        });
        self.hits += u64::from(result.is_some());
        if self.requests.is_power_of_two() {
            eprintln!(
                "nvn.source_variants kind={kind} requests={} hits={} revisited={} entries={} spirv_bytes={}",
                self.requests, self.hits, self.revisited, self.entries, self.bytes
            );
        }
        result
    }

    pub(super) fn latest(&self, key: K) -> Option<&V> {
        self.programs.get(&key)?.back().map(|entry| &entry.value)
    }

    pub(super) fn insert(&mut self, key: K, answers: shader::Answers, value: V, bytes: usize) {
        self.clock = self.clock.saturating_add(1);
        let variants = self.programs.entry(key).or_default();
        // A batched graphics request can contain the same stage more than once.
        if let Some(index) = variants.iter().position(|entry| entry.answers == answers) {
            let old = variants.remove(index).unwrap();
            self.bytes -= old.bytes;
            self.entries -= 1;
        }
        variants.push_back(Entry {
            answers,
            value,
            bytes,
            used: self.clock,
        });
        self.bytes += bytes;
        self.entries += 1;
        if variants.len() > PER_PROGRAM {
            let old = variants.pop_front().unwrap();
            self.bytes -= old.bytes;
            self.entries -= 1;
        }
        while self.entries > MAX_ENTRIES || self.bytes > MAX_SPIRV_BYTES {
            let Some(key) = self
                .programs
                .iter()
                .filter_map(|(&key, variants)| variants.front().map(|entry| (key, entry.used)))
                .min_by_key(|(_, used)| *used)
                .map(|(key, _)| key)
            else {
                break;
            };
            let variants = self.programs.get_mut(&key).unwrap();
            let old = variants.pop_front().unwrap();
            self.bytes -= old.bytes;
            self.entries -= 1;
            if variants.is_empty() {
                self.programs.remove(&key);
            }
        }
    }
}
