//! Retain checked source inputs across exact graphics-request variants.
use shader::native::{GraphicsRequest, Source};
use std::{
    collections::{HashMap, VecDeque},
    mem::size_of,
    path::PathBuf,
    sync::Arc,
};

type Key = [u8; 32];
const MAX_SOURCES: usize = 1024;
const MAX_INPUT_BYTES: usize = 64 * 1024 * 1024;

struct Entry {
    source: Source,
    bytes: usize,
    referenced: bool,
}

pub(super) struct Sources {
    // This owner never changes roots. Request records are validated separately
    // on every preparation, before their checked source identity reaches us.
    root: Arc<PathBuf>,
    entries: HashMap<Key, Entry>,
    clock: VecDeque<Key>,
    bytes: usize,
}

impl Sources {
    pub(super) fn new(root: Arc<PathBuf>) -> Self {
        Self {
            root,
            entries: HashMap::with_capacity(MAX_SOURCES),
            clock: VecDeque::with_capacity(MAX_SOURCES),
            bytes: 0,
        }
    }

    pub(super) fn load(&mut self, request: &GraphicsRequest) -> Result<Source, String> {
        let key = request.source_identity();
        let source = if let Some(entry) = self.entries.get_mut(&key) {
            entry.referenced = true;
            entry.source.fork_inputs()
        } else {
            // Authenticate the native link, original source file, declared
            // extents and complete paired-task identity before retaining it.
            let source = request.load_source(&self.root)?;
            let bytes = input_bytes(&source);
            if bytes <= MAX_INPUT_BYTES {
                self.make_room(bytes);
                self.entries.insert(
                    key,
                    Entry {
                        source: source.fork_inputs(),
                        bytes,
                        referenced: true,
                    },
                );
                self.clock.push_back(key);
                self.bytes += bytes;
            }
            source
        };
        Ok(source)
    }

    fn make_room(&mut self, bytes: usize) {
        while self.entries.len() >= MAX_SOURCES || self.bytes + bytes > MAX_INPUT_BYTES {
            let key = self.clock.pop_front().expect("retained source clock");
            let entry = self.entries.get_mut(&key).expect("retained source entry");
            if std::mem::replace(&mut entry.referenced, false) {
                self.clock.push_back(key);
            } else {
                self.bytes -= self.entries.remove(&key).unwrap().bytes;
            }
        }
    }
}

fn input_bytes(source: &Source) -> usize {
    // Shared slices are charged in full for each source; recursive task cells
    // are private. Container capacities are separately bounded by MAX_SOURCES.
    size_of::<Source>()
        .saturating_add(4 * size_of::<usize>())
        .saturating_add(source.control().len())
        .saturating_add(source.code().len())
        .saturating_add(source.task().map_or(0, |task| input_bytes(task)))
}
