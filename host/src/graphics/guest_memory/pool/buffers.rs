//! Admission owns one immutable SDK buffer directory. Wrapper changes copy
//! only changed ordered pages; physical pools stay independently protected and
//! command buffers retain their original physical allocations.
use super::*;
mod pages;
use pages::Pages;

#[derive(Clone)]
pub(super) struct Buffer {
    pub(super) pool: Arc<Pool>,
    pub(super) object: u64,
    pub(super) offset: u64,
    pub(super) size: u64,
}

#[derive(Clone, Default)]
pub(in crate::graphics) struct Directory {
    entries: Pages<Buffer>,
    generation: u64,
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
        let directory = Arc::make_mut(directory);
        directory.generation = generation;
        Ok(directory)
    }

    pub(super) fn replace(&mut self, object: u64, buffer: Buffer) {
        self.entries.insert(object, buffer);
    }

    pub(super) fn remove(&mut self, object: u64) -> Option<Buffer> {
        self.entries.remove(&object)
    }
}

const SHARDS: usize = 32;

#[derive(Default)]
struct Shard {
    live: platform::fast_hash::FastHashMap<u64, Buffer>,
    deltas: platform::fast_hash::FastHashMap<u64, Option<Buffer>>,
}

struct SharedInner {
    shards: [std::sync::RwLock<Shard>; SHARDS],
    dirty: std::sync::atomic::AtomicBool,
    snapshot: std::sync::Mutex<Arc<Directory>>,
}

impl Default for SharedInner {
    fn default() -> Self {
        Self {
            shards: std::array::from_fn(|_| std::sync::RwLock::new(Shard::default())),
            dirty: std::sync::atomic::AtomicBool::new(false),
            snapshot: std::sync::Mutex::new(Arc::new(Directory::default())),
        }
    }
}

#[inline]
fn shard_index(object: u64) -> usize {
    let mixed = (object >> 5).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    (mixed ^ (mixed >> 32)) as usize & (SHARDS - 1)
}

#[derive(Clone, Default)]
pub(super) struct Shared(Arc<SharedInner>);

impl Shared {
    fn poisoned() -> BootFault {
        BootFault::Poisoned {
            what: "NVN buffer directory",
        }
    }

    fn read_shard<T>(
        &self,
        cpu: Option<&mut cpu::Cpu>,
        object: u64,
        body: impl FnOnce(&Shard) -> Result<T, BootFault>,
    ) -> Result<T, BootFault> {
        let shard = &self.0.shards[shard_index(object)];
        match shard.try_read() {
            Ok(guard) => return body(&guard),
            Err(std::sync::TryLockError::Poisoned(_)) => return Err(Self::poisoned()),
            Err(std::sync::TryLockError::WouldBlock) => {}
        }
        if let Some(cpu) = cpu {
            let workers = crate::active::with_rest(|rest| rest.workers.clone());
            workers.wait_host_once(cpu, || {
                let guard = shard.read().map_err(|_| Self::poisoned())?;
                body(&guard)
            })
        } else {
            let guard = shard.read().map_err(|_| Self::poisoned())?;
            body(&guard)
        }
    }

    fn write_shard<T>(
        &self,
        cpu: &mut cpu::Cpu,
        object: u64,
        body: impl FnOnce(&mut Shard) -> Result<T, BootFault>,
    ) -> Result<T, BootFault> {
        let shard = &self.0.shards[shard_index(object)];
        match shard.try_write() {
            Ok(mut guard) => return body(&mut guard),
            Err(std::sync::TryLockError::Poisoned(_)) => return Err(Self::poisoned()),
            Err(std::sync::TryLockError::WouldBlock) => {}
        }
        let workers = crate::active::with_rest(|rest| rest.workers.clone());
        workers.wait_host_once(cpu, || {
            let mut guard = shard.write().map_err(|_| Self::poisoned())?;
            body(&mut guard)
        })
    }

    pub(super) fn lookup(
        &self,
        cpu: Option<&mut cpu::Cpu>,
        object: u64,
    ) -> Result<(u64, u64, u64, u64), BootFault> {
        self.read_shard(cpu, object, |shard| {
            let b = shard
                .live
                .get(&object)
                .ok_or_else(|| fault(("unknown NVN buffer", object)))?;
            Ok((b.object, b.pool.serial, b.offset, b.size))
        })
    }

    pub(super) fn install(
        &self,
        cpu: &mut cpu::Cpu,
        object: u64,
        buffer: Buffer,
    ) -> Result<(), BootFault> {
        self.write_shard(cpu, object, |shard| {
            shard.live.insert(object, buffer.clone());
            shard.deltas.insert(object, Some(buffer));
            // Publish dirty while holding the shard write lock so any
            // snapshot draining after clearing dirty observes this delta.
            self.0.dirty.store(true, Ordering::Release);
            Ok(())
        })
    }

    pub(super) fn remove(&self, cpu: &mut cpu::Cpu, object: u64) -> Result<(), BootFault> {
        self.write_shard(cpu, object, |shard| {
            if shard.live.remove(&object).is_some() {
                shard.deltas.insert(object, None);
                self.0.dirty.store(true, Ordering::Release);
            }
            Ok(())
        })
    }

    pub(super) fn snapshot(&self) -> Result<Arc<Directory>, BootFault> {
        let mut snap = super::super::read_owner::lock(&self.0.snapshot, "buffer_directory")?;
        if !self.0.dirty.load(Ordering::Acquire) || !self.0.dirty.swap(false, Ordering::AcqRel) {
            return Ok(snap.clone());
        }
        // Drain all shards with pending deltas while holding `snapshot`.
        // Holding each shard lock after clearing `dirty` preserves strict
        // linearizability: any writer finishing before `snapshot()` returns
        // either had its delta drained here or set `dirty = true` after our
        // swap for the next snapshot.
        let mut drained = Vec::new();
        for shard in &self.0.shards {
            let has_deltas = {
                let guard = shard.read().map_err(|_| Self::poisoned())?;
                !guard.deltas.is_empty()
            };
            if has_deltas {
                let mut guard = shard.write().map_err(|_| Self::poisoned())?;
                if !guard.deltas.is_empty() {
                    drained.push(std::mem::take(&mut guard.deltas));
                }
            }
        }
        let any_change = drained.iter().any(|batch| {
            batch
                .iter()
                .any(|(object, change)| change.is_some() || snap.entries.contains_key(object))
        });
        if any_change {
            let dir = Directory::write(&mut snap)?;
            for batch in drained {
                for (object, change) in batch {
                    match change {
                        Some(buffer) => dir.replace(object, buffer),
                        None => {
                            dir.remove(object);
                        }
                    }
                }
            }
        }
        Ok(snap.clone())
    }
}

impl Resources {
    pub(in crate::graphics) fn buffer_snapshot(&self) -> Result<Arc<Directory>, BootFault> {
        self.pools.buffers.snapshot()
    }
}
