//! Admission owns one immutable SDK buffer directory. Wrapper changes copy
//! its metadata once per shared generation; physical pools stay independently
//! protected and command buffers retain their original physical allocations.
use super::*;
use std::sync::Weak;

#[derive(Clone)]
pub(super) struct Buffer {
    pub(super) incarnation: Arc<()>,
    pub(super) pool: Arc<Pool>,
    pub(super) object: u64,
    pub(super) offset: u64,
    pub(super) size: u64,
}

#[derive(Clone, Default)]
pub(in crate::graphics) struct Directory {
    pub(super) entries: BTreeMap<u64, Buffer>,
    starts: BTreeMap<u64, BTreeSet<u64>>,
    generation: u64,
}

#[derive(Clone)]
pub(in crate::graphics::guest_memory) struct Choice {
    base: u64,
    size: u64,
    incarnation: Weak<()>,
}

impl Choice {
    pub(in crate::graphics::guest_memory) fn bounds(&self) -> (u64, u64) {
        (self.base, self.size)
    }
}

impl Directory {
    pub(in crate::graphics) fn generation(&self) -> u64 {
        self.generation
    }

    pub(in crate::graphics) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(super) fn write(directory: &mut Arc<Self>) -> Result<&mut Self, BootFault> {
        let generation = add(directory.generation, 1)?;
        if Arc::strong_count(directory) > 1 {
            static COPIES: AtomicU64 = AtomicU64::new(0);
            static ENTRIES: AtomicU64 = AtomicU64::new(0);
            let entries = ENTRIES.fetch_add(directory.entries.len() as u64, Ordering::Relaxed)
                + directory.entries.len() as u64;
            let copies = COPIES.fetch_add(1, Ordering::Relaxed) + 1;
            if copies.is_power_of_two() {
                eprintln!(
                    "nvn: admitted buffer directory copies={copies} copied_entries={entries} last_entries={}; metadata only, physical ownership unchanged",
                    directory.entries.len(),
                );
            }
        }
        let directory = Arc::make_mut(directory);
        directory.generation = generation;
        Ok(directory)
    }

    pub(super) fn insert(&mut self, object: u64, buffer: Buffer) {
        self.starts
            .entry(buffer.pool.address + buffer.offset)
            .or_default()
            .insert(object);
        self.entries.insert(object, buffer);
    }

    pub(super) fn remove(&mut self, object: u64) -> Option<Buffer> {
        let buffer = self.entries.remove(&object)?;
        let base = buffer.pool.address + buffer.offset;
        let row = self.starts.get_mut(&base).expect("buffer index");
        row.remove(&object);
        if row.is_empty() {
            self.starts.remove(&base);
        }
        Some(buffer)
    }

    fn covering(&self, pool: &Pool, ptr: u64) -> Option<(u64, u64, &Buffer)> {
        // This bound only grows and may include newer wrappers. It can widen
        // the search of an older snapshot, never omit a captured candidate.
        let largest = pool.largest_buffer.load(Ordering::Relaxed);
        let first = pool
            .address
            .max(ptr.saturating_sub(largest.saturating_sub(1)));
        self.starts
            .range(first..=ptr)
            .rev()
            .find_map(|(&base, objects)| {
                objects
                    .iter()
                    .filter_map(|&id| self.entries.get(&id).map(|buffer| (id, buffer)))
                    .filter(|(_, b)| b.pool.serial == pool.serial && ptr - base < b.size)
                    .map(|(id, b)| (base, id, b))
                    .min_by_key(|r| r.2.size)
            })
    }

    pub(in crate::graphics::guest_memory) fn choice(
        &self,
        pool: &Pool,
        ptr: u64,
    ) -> Option<Choice> {
        self.covering(pool, ptr).map(|(base, _, buffer)| Choice {
            base,
            size: buffer.size,
            incarnation: Arc::downgrade(&buffer.incarnation),
        })
    }

    pub(in crate::graphics::guest_memory) fn matches(
        &self,
        pool: &Pool,
        ptr: u64,
        expected: &Option<Choice>,
    ) -> bool {
        match (self.covering(pool, ptr), expected) {
            (None, None) => true,
            (Some((base, _, buffer)), Some(expected)) => {
                base == expected.base
                    && buffer.size == expected.size
                    && Arc::as_ptr(&buffer.incarnation) == expected.incarnation.as_ptr()
            }
            _ => false,
        }
    }

    pub(in crate::graphics::guest_memory) fn contains(
        &self,
        object: u64,
        incarnation: &Weak<()>,
    ) -> bool {
        self.entries
            .get(&object)
            .is_some_and(|buffer| Arc::as_ptr(&buffer.incarnation) == incarnation.as_ptr())
    }

    pub(in crate::graphics::guest_memory) fn live_buffer(
        &self,
        pools: &Index,
        at: u64,
        size: u64,
    ) -> Option<(Weak<Pool>, Weak<()>, u64)> {
        let pool = pools.find(at, size)?;
        let (base, object, buffer) = self.covering(pool, at)?;
        (size <= buffer.size - (at - base)).then(|| {
            (
                Arc::downgrade(pool),
                Arc::downgrade(&buffer.incarnation),
                object,
            )
        })
    }
}

#[derive(Clone, Default)]
pub(super) struct Shared(Arc<std::sync::Mutex<Arc<Directory>>>);

impl Shared {
    pub(super) fn lock(&self) -> Result<std::sync::MutexGuard<'_, Arc<Directory>>, BootFault> {
        super::super::read_owner::lock(&self.0, "buffer_directory")
    }

    fn remove_from(directory: &mut Arc<Directory>, object: u64) -> Result<(), BootFault> {
        if !directory.entries.contains_key(&object) {
            return Ok(());
        }
        if let Some(buffer) = Directory::write(directory)?.remove(object) {
            if *TRACE_OWNERS {
                eprintln!("nvn.buffer_owner retire object={object:x}");
            }
            let base = buffer.pool.address + buffer.offset;
            buffer.pool.change_buffers(base..base + buffer.size)?;
        }
        Ok(())
    }

    pub(super) fn remove(&self, object: u64) -> Result<(), BootFault> {
        let mut directory = self.lock()?;
        Self::remove_from(&mut directory, object)
    }

    pub(super) fn install(&self, object: u64, buffer: Buffer) -> Result<(), BootFault> {
        let mut directory = self.lock()?;
        Self::remove_from(&mut directory, object)?;
        let base = buffer.pool.address + buffer.offset;
        buffer.pool.change_buffers(base..base + buffer.size)?;
        buffer
            .pool
            .largest_buffer
            .fetch_max(buffer.size, Ordering::Relaxed);
        if *TRACE_OWNERS {
            eprintln!(
                "nvn.buffer_owner install object={object:x} pool={} address={base:x} bytes={:x}",
                buffer.pool.serial, buffer.size,
            );
        }
        Directory::write(&mut directory)?.insert(object, buffer);
        Ok(())
    }
}

impl ReadPools {
    pub(in crate::graphics::guest_memory) fn buffer_directory(
        &self,
    ) -> Result<std::sync::MutexGuard<'_, Arc<Directory>>, BootFault> {
        self.buffers.lock()
    }
}

impl Resources {
    pub(in crate::graphics) fn buffer_snapshot(&self) -> Result<Arc<Directory>, BootFault> {
        Ok(self.pools.buffers.lock()?.clone())
    }
}
