//! Admission owns one immutable SDK buffer directory. Wrapper changes copy
//! only changed ordered pages; physical pools stay independently protected and
//! command buffers retain their original physical allocations.
use super::*;
use std::sync::Weak;
mod pages;
use pages::Pages;

#[derive(Clone)]
pub(super) struct Buffer {
    pub(super) incarnation: Arc<()>,
    pub(super) pool: Arc<Pool>,
    pub(super) object: u64,
    pub(super) offset: u64,
    pub(super) size: u64,
}

/// Equal-base buffer wrappers retain their original ascending object order.
#[derive(Clone)]
enum Objects {
    One(u64),
    Many(Arc<Pages<()>>),
}

impl Objects {
    fn insert(&mut self, object: u64) {
        match self {
            Self::One(old) if *old == object => {}
            Self::One(old) => {
                let mut objects = Pages::default();
                objects.insert(*old, ());
                objects.insert(object, ());
                *self = Self::Many(Arc::new(objects));
            }
            Self::Many(objects) => {
                if !objects.contains_key(&object) {
                    Arc::make_mut(objects).insert(object, ());
                }
            }
        }
    }

    /// Remove one member and report whether the caller must remove this row.
    fn remove(&mut self, object: u64) -> bool {
        match self {
            Self::One(old) => *old == object,
            Self::Many(objects) => {
                if !objects.contains_key(&object) {
                    return false;
                }
                let objects = Arc::make_mut(objects);
                objects.remove(&object);
                match objects.len() {
                    0 => true,
                    1 => {
                        let only = *objects.iter().next().expect("one buffer object").0;
                        *self = Self::One(only);
                        false
                    }
                    _ => false,
                }
            }
        }
    }

    fn iter(&self) -> impl DoubleEndedIterator<Item = &u64> {
        let (one, many) = match self {
            Self::One(object) => (Some(object), None),
            Self::Many(objects) => (None, Some(objects)),
        };
        one.into_iter().chain(
            many.into_iter()
                .flat_map(|objects| objects.iter().map(|(key, _)| key)),
        )
    }
}

#[derive(Clone, Default)]
pub(in crate::graphics) struct Directory {
    entries: Pages<Buffer>,
    starts: Pages<Objects>,
    history: Arc<()>,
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

    pub(in crate::graphics::guest_memory) fn history(&self) -> &Arc<()> {
        &self.history
    }

    pub(in crate::graphics) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(super) fn buffer(&self, object: u64) -> Option<&Buffer> {
        self.entries.get(&object)
    }

    pub(super) fn write(directory: &mut Arc<Self>) -> Result<&mut Self, BootFault> {
        let generation = add(directory.generation, 1)?;
        let directory = Arc::make_mut(directory);
        directory.generation = generation;
        Ok(directory)
    }

    pub(super) fn replace(&mut self, object: u64, buffer: Buffer) {
        let new_base = buffer.pool.address + buffer.offset;
        if let Some(old) = self.entries.insert(object, buffer) {
            let old_base = old.pool.address + old.offset;
            if old_base == new_base {
                return;
            }
            let removed = self
                .starts
                .update_or_remove(&old_base, |row| row.remove(object));
            debug_assert!(removed, "buffer index");
        }
        self.starts.update_or_insert(
            new_base,
            |objects| objects.insert(object),
            || Objects::One(object),
        );
    }

    pub(super) fn remove(&mut self, object: u64) -> Option<Buffer> {
        let buffer = self.entries.remove(&object)?;
        let base = buffer.pool.address + buffer.offset;
        let removed = self
            .starts
            .update_or_remove(&base, |row| row.remove(object));
        debug_assert!(removed, "buffer index");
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
            .range(first, ptr)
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

    pub(super) fn remove_from(
        directory: &mut Arc<Directory>,
        object: u64,
    ) -> Result<(), BootFault> {
        if !directory.entries.contains_key(&object) {
            return Ok(());
        }
        Directory::write(directory)?.remove(object);
        Ok(())
    }

    pub(super) fn owner(&self) -> &std::sync::Mutex<Arc<Directory>> {
        &self.0
    }

    pub(super) fn install_in(
        directory: &mut Arc<Directory>,
        object: u64,
        buffer: Buffer,
    ) -> Result<(), BootFault> {
        buffer
            .pool
            .largest_buffer
            .fetch_max(buffer.size, Ordering::Relaxed);
        Directory::write(directory)?.replace(object, buffer);
        Ok(())
    }
}

impl Resources {
    pub(in crate::graphics) fn buffer_snapshot(&self) -> Result<Arc<Directory>, BootFault> {
        Ok(self.pools.buffers.lock()?.clone())
    }
}
