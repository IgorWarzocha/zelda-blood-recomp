//! Capture-only reasons compare the previous built scalar key for each source.
//! No Source Arc, descriptor witness, material or physical owner is retained.
use super::Key;
use std::{
    collections::{HashMap, VecDeque},
    fmt,
    mem::size_of,
    sync::Arc,
};

const MAX_SOURCES: usize = 1024;
const INDEX_BOUND: usize =
    2 * MAX_SOURCES * (size_of::<([u8; 32], Arc<Key>)>() + size_of::<usize>())
        + 2 * MAX_SOURCES * size_of::<[u8; 32]>();
const PAYLOAD_BYTES: usize = 1024 * 1024 - INDEX_BOUND;
const TIC_MASK: u32 = (1 << 20) - 1;

#[derive(Default)]
pub(super) struct Reasons {
    previous: HashMap<[u8; 32], Arc<Key>>,
    order: VecDeque<[u8; 32]>,
    bytes: usize,
    first_source: u64,
    directories: u64,
    capability: u64,
    words: u64,
    same: u64,
    word_count: u64,
    unknown: u64,
    tic: u64,
    sampler: u64,
    evictions: u64,
    oversized: u64,
    input_words: u64,
    input_bytes: u64,
}

fn key_bytes(key: &Key) -> usize {
    size_of::<Key>() + 2 * size_of::<usize>() + key.words.capacity() * size_of::<Option<u32>>()
}

impl Reasons {
    // Every lookup receives a newly constructed handle-word vector. These
    // constant-time totals count its capacity, not allocator size classes.
    pub(super) fn request(&mut self, key: &Key) {
        self.input_words += key.words.len() as u64;
        self.input_bytes += (key.words.capacity() * size_of::<Option<u32>>()) as u64;
    }

    pub(super) fn built(&mut self, key: &Arc<Key>, missing: bool) {
        if !platform::frame_trace::event_enabled("nvn_stage_preparation") {
            if !self.previous.is_empty() {
                self.previous.clear();
                self.order.clear();
                self.bytes = 0;
            }
            return;
        }
        if missing {
            self.compare(key);
        }
        let bytes = key_bytes(key);
        if bytes > PAYLOAD_BYTES {
            self.oversized += 1;
            return;
        }
        self.bytes += bytes;
        if let Some(old) = self.previous.insert(key.source, key.clone()) {
            self.bytes -= key_bytes(&old);
        } else {
            self.order.push_back(key.source);
        }
        while self.previous.len() > MAX_SOURCES || self.bytes > PAYLOAD_BYTES {
            let source = self.order.pop_front().expect("retained scalar key source");
            let old = self.previous.remove(&source).expect("retained scalar key");
            self.bytes -= key_bytes(&old);
            self.evictions += 1;
        }
    }

    fn compare(&mut self, key: &Key) {
        let Some(old) = self.previous.get(&key.source) else {
            self.first_source += 1;
            return;
        };
        if old.directories != key.directories {
            self.directories += 1;
        } else if old.null_descriptor != key.null_descriptor {
            self.capability += 1;
        } else if old.words == key.words {
            self.same += 1;
        } else {
            self.words += 1;
            self.word_count += u64::from(old.words.len() != key.words.len());
            let (mut unknown, mut tic, mut sampler) = (false, false, false);
            for (old, new) in old.words.iter().zip(&key.words) {
                match (old, new) {
                    (Some(a), Some(b)) => {
                        tic |= a & TIC_MASK != b & TIC_MASK;
                        sampler |= a >> 20 != b >> 20;
                    }
                    (None, None) => {}
                    _ => unknown = true,
                }
            }
            self.unknown += u64::from(unknown);
            self.tic += u64::from(tic);
            self.sampler += u64::from(sampler);
        }
    }
}

impl fmt::Display for Reasons {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            first_source,
            directories,
            capability,
            words,
            same,
            word_count,
            unknown,
            tic,
            sampler,
            evictions,
            oversized,
            input_words,
            input_bytes,
            ..
        } = self;
        let sources = self.previous.len();
        let bytes = self.bytes + INDEX_BOUND;
        write!(
            f,
            "material_key_first_source={first_source} material_key_changed_directories={directories} material_key_changed_capability={capability} material_key_changed_words={words} material_key_same_previous={same} material_key_changed_word_count={word_count} material_key_changed_unknown={unknown} material_key_changed_tic={tic} material_key_changed_sampler={sampler} material_key_field_history_sources={sources} material_key_field_history_bound_bytes={bytes} material_key_field_history_evictions={evictions} material_key_field_history_oversized={oversized} material_key_input_words={input_words} material_key_input_capacity_bytes={input_bytes}"
        )
    }
}
