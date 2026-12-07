//! Owned metadata leases survive accepted queue work without a thread-bound guard.
//!
//! Short synchronous readers (`try_read_ref`) use per-thread cache-line-padded
//! reader shards so concurrent guest threads never bounce a shared mutex or
//! refcount while no exclusive metadata writer is active or waiting.
use super::fault;
use crate::fault::BootFault;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};

const SHARDS: usize = 64;

static NEXT_SHARD: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    static THREAD_SHARD: usize = NEXT_SHARD.fetch_add(1, Ordering::Relaxed) & (SHARDS - 1);
}

#[repr(align(64))]
struct Shard(AtomicUsize);

impl Shard {
    const fn new() -> Self {
        Self(AtomicUsize::new(0))
    }
}

#[derive(Default)]
struct WaitState {
    writing: bool,
    waiting_writers: usize,
}

pub(super) struct Metadata {
    /// Non-zero whenever a writer holds or is waiting for exclusive access.
    writer_state: AtomicUsize,
    /// Cross-thread owned `Read` leases (may be dropped on another thread).
    owned_readers: AtomicUsize,
    /// Per-thread cache-line-padded shards for short synchronous `ReadRef` leases.
    shards: [Shard; SHARDS],
    wait: Mutex<WaitState>,
    changed: Condvar,
}

impl Default for Metadata {
    fn default() -> Self {
        Self {
            writer_state: AtomicUsize::new(0),
            owned_readers: AtomicUsize::new(0),
            shards: [const { Shard::new() }; SHARDS],
            wait: Mutex::new(WaitState::default()),
            changed: Condvar::new(),
        }
    }
}

pub(super) struct Read(Arc<Metadata>);
pub(super) struct ReadRef<'a> {
    meta: &'a Metadata,
    shard: &'a AtomicUsize,
}
pub(super) struct Write(Arc<Metadata>);

impl Metadata {
    fn any_readers(&self) -> bool {
        if self.owned_readers.load(Ordering::Acquire) != 0 {
            return true;
        }
        self.shards
            .iter()
            .any(|shard| shard.0.load(Ordering::Acquire) != 0)
    }

    #[cold]
    #[inline(never)]
    fn notify_waiters(&self) {
        let _wait = self.wait.lock().unwrap_or_else(|e| e.into_inner());
        self.changed.notify_all();
    }

    /// Lock-free, zero-`Arc::clone` short synchronous read lease on this thread's
    /// cache-line-padded shard. Returns `Ok(None)` if a writer is active or waiting.
    #[inline]
    pub(super) fn try_read_ref(&self) -> Result<Option<ReadRef<'_>>, BootFault> {
        if self.writer_state.load(Ordering::Relaxed) != 0 {
            return Ok(None);
        }
        let idx = THREAD_SHARD.try_with(|&i| i).unwrap_or(0);
        let shard = &self.shards[idx].0;
        let prev = shard.fetch_add(1, Ordering::SeqCst);
        if prev == usize::MAX {
            shard.fetch_sub(1, Ordering::SeqCst);
            return Err(fault("NVN metadata reader count exhausted"));
        }
        if self.writer_state.load(Ordering::SeqCst) != 0 {
            shard.fetch_sub(1, Ordering::SeqCst);
            self.notify_waiters();
            return Ok(None);
        }
        Ok(Some(ReadRef { meta: self, shard }))
    }

    pub(super) fn try_read(self: &Arc<Self>) -> Result<Option<Read>, BootFault> {
        if self.writer_state.load(Ordering::Relaxed) != 0 {
            return Ok(None);
        }
        let prev = self.owned_readers.fetch_add(1, Ordering::SeqCst);
        if prev == usize::MAX {
            self.owned_readers.fetch_sub(1, Ordering::SeqCst);
            return Err(fault("NVN metadata reader count exhausted"));
        }
        if self.writer_state.load(Ordering::SeqCst) != 0 {
            self.owned_readers.fetch_sub(1, Ordering::SeqCst);
            self.notify_waiters();
            return Ok(None);
        }
        Ok(Some(Read(self.clone())))
    }

    pub(super) fn read(self: &Arc<Self>) -> Result<Read, BootFault> {
        if let Some(read) = self.try_read()? {
            return Ok(read);
        }
        let mut wait = self
            .wait
            .lock()
            .map_err(|_| fault("NVN metadata owner poisoned"))?;
        while wait.writing || wait.waiting_writers != 0 {
            wait = self
                .changed
                .wait(wait)
                .map_err(|_| fault("NVN metadata wait poisoned"))?;
        }
        let prev = self.owned_readers.fetch_add(1, Ordering::SeqCst);
        if prev == usize::MAX {
            self.owned_readers.fetch_sub(1, Ordering::SeqCst);
            return Err(fault("NVN metadata reader count exhausted"));
        }
        drop(wait);
        Ok(Read(self.clone()))
    }

    pub(super) fn try_write(self: &Arc<Self>) -> Result<Option<Write>, BootFault> {
        let mut wait = self
            .wait
            .lock()
            .map_err(|_| fault("NVN metadata owner poisoned"))?;
        if wait.writing || wait.waiting_writers != 0 {
            return Ok(None);
        }
        self.writer_state.store(1, Ordering::SeqCst);
        if self.any_readers() {
            self.writer_state.store(0, Ordering::Release);
            return Ok(None);
        }
        wait.writing = true;
        Ok(Some(Write(self.clone())))
    }

    pub(super) fn write(self: &Arc<Self>) -> Result<Write, BootFault> {
        let mut wait = self
            .wait
            .lock()
            .map_err(|_| fault("NVN metadata owner poisoned"))?;
        wait.waiting_writers += 1;
        self.writer_state.store(1, Ordering::SeqCst);
        while wait.writing || self.any_readers() {
            wait = self
                .changed
                .wait(wait)
                .map_err(|_| fault("NVN metadata wait poisoned"))?;
        }
        wait.waiting_writers -= 1;
        wait.writing = true;
        Ok(Write(self.clone()))
    }
}

impl Drop for ReadRef<'_> {
    #[inline]
    fn drop(&mut self) {
        self.shard.fetch_sub(1, Ordering::SeqCst);
        if self.meta.writer_state.load(Ordering::SeqCst) != 0 {
            self.meta.notify_waiters();
        }
    }
}

impl Drop for Read {
    fn drop(&mut self) {
        self.0.owned_readers.fetch_sub(1, Ordering::SeqCst);
        if self.0.writer_state.load(Ordering::SeqCst) != 0 {
            self.0.notify_waiters();
        }
    }
}

impl Drop for Write {
    fn drop(&mut self) {
        let mut wait = self.0.wait.lock().unwrap_or_else(|e| e.into_inner());
        wait.writing = false;
        if wait.waiting_writers == 0 {
            self.0.writer_state.store(0, Ordering::Release);
        }
        self.0.changed.notify_all();
    }
}
