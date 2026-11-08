//! Recording copies and submit preparation.
//!
//! A finished handle addresses one host copy, `Begin` through `End`. The copy
//! is indexed by the one control-memory byte active when `EndRecording` ran
//! (`ctl_used` within the control buffer, or the first byte once that budget
//! is exhausted). Adding that byte again drops the copy. A copy with no
//! control memory is not in any releasable range.
//!
//! `used_at` is the submit number that last read the copy. Releasing it while
//! `used_at` is still ahead of [`Recordings::note_replayed`] keeps the bytes
//! until replay catches up. Asynchronous preparation clones a copy that an
//! earlier submit has not replayed when that copy may still contain deferred
//! operands, so the in-flight replay keeps the values it already resolved.
//!
//! Synchronous preparation waits for each `WaitSync` producer as the walk
//! reaches it, then reads deferred operands. Asynchronous preparation
//! snapshots the recordings, collects those fences, and only then waits. If
//! any fence is still pending it replays private copies made before the wait,
//! so another queue can release or record while this thread is blocked.
//! `defer_wait` returning true leaves the fence to replay and does not wait.
//!
//! Operand reads and sync snapshots must not call back into this table.
//! `SubmitIo::wait_fence` may: the table lock is not held, and a nested
//! asynchronous prepare is rejected.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};

use crate::record::{
    BindHandles, Body, CommandHandle, Error, GuestAddr, Operand, PushConstants, SyncState,
    SYNC_MAGIC,
};

const COPY_PAGE_SHIFT: u32 = 16;

/// Guest memory and fences submit preparation reads. The command slice does
/// not turn a [`GuestAddr`] into a host pointer.
pub trait SubmitIo {
    fn read_handles(&mut self, source: GuestAddr, count: usize) -> Result<Vec<u64>, Error>;
    fn read_bytes(&mut self, source: GuestAddr, len: usize) -> Result<Vec<u8>, Error>;
    fn read_sync(&mut self, sync: GuestAddr) -> Result<SyncState, Error>;
    fn fence_done(&mut self) -> u64;
    /// Block until `target` is visible to the CPU, including completion callbacks.
    fn wait_fence(&mut self, target: u64) -> Result<(), Error>;
    /// `true` keeps the fence with the replay packet instead of waiting here.
    fn defer_wait(&mut self, handles: &[CommandHandle], target: u64) -> bool;
}

/// Live copies, zombies still queued for replay, and the submit counter.
pub struct Recordings {
    submits: AtomicU64,
    replayed: AtomicU64,
    preparing: AtomicBool,
    inner: Mutex<Inner>,
}

struct Inner {
    next_id: u64,
    slots: HashMap<u64, Slot>,
    pages: HashMap<u64, Vec<u64>>,
    zombies: Vec<u64>,
}

struct Slot {
    records: Vec<Body>,
    bytes: u64,
    used_at: u64,
    /// 0 unknown, 1 no deferred operands, 2 some. Only asynchronous prepare sets 1 or 2.
    deferred: u8,
    live: bool,
    lo: u64,
    hi: u64,
}

struct Snap {
    records: Vec<Body>,
    bytes: u64,
    deferred: u8,
}

enum WaitSink<'a> {
    Block,
    Collect(&'a mut Vec<u64>),
}

struct PrepareGuard<'a> {
    flag: &'a AtomicBool,
}

impl Drop for PrepareGuard<'_> {
    fn drop(&mut self) {
        self.flag.store(false, Ordering::Release);
    }
}

impl Recordings {
    pub fn new() -> Self {
        Self {
            submits: AtomicU64::new(0),
            replayed: AtomicU64::new(0),
            preparing: AtomicBool::new(false),
            inner: Mutex::new(Inner {
                next_id: 1,
                slots: HashMap::new(),
                pages: HashMap::new(),
                zombies: Vec::new(),
            }),
        }
    }

    pub fn submit_count(&self) -> u64 {
        self.submits.load(Ordering::Relaxed)
    }

    /// Newest submit number the replay thread has finished. Release and
    /// asynchronous prepare read this when they decide which copies to free.
    pub fn note_replayed(&self, submit: u64) {
        self.replayed.store(submit, Ordering::Relaxed);
    }

    pub fn handle_live(&self, handle: CommandHandle) -> bool {
        self.lock().is_live(handle)
    }

    /// Bytes from `Begin` through `End`, or 0 when the handle is not live.
    /// Zombies and private replay copies are not live.
    pub fn handle_bytes(&self, handle: CommandHandle) -> u64 {
        self.lock()
            .slots
            .get(&handle.value())
            .filter(|slot| slot.live)
            .map(|slot| slot.bytes)
            .unwrap_or(0)
    }

    /// Records of a live copy, a zombie, or a private replay copy. Fails once
    /// the replay cursor has allowed that memory to be freed.
    pub fn recording(&self, handle: CommandHandle) -> Result<Vec<Body>, Error> {
        self.lock()
            .slots
            .get(&handle.value())
            .map(|slot| slot.records.clone())
            .ok_or(Error::NotLive)
    }

    pub(crate) fn publish_copy(
        &self,
        lo: u64,
        hi: u64,
        records: Vec<Body>,
        bytes: u64,
    ) -> Result<CommandHandle, Error> {
        validate(&records)?;
        let mut inner = self.lock();
        let id = inner.alloc_id();
        let page = lo >> COPY_PAGE_SHIFT;
        inner.pages.entry(page).or_default().push(id);
        inner.slots.insert(
            id,
            Slot {
                records,
                bytes,
                used_at: 0,
                deferred: 0,
                live: true,
                lo,
                hi,
            },
        );
        Ok(CommandHandle::new(id))
    }

    pub(crate) fn release_control(&self, lo: u64, hi: u64) {
        if hi <= lo {
            return;
        }
        let replayed = self.replayed.load(Ordering::Relaxed);
        self.lock().release(lo, hi, replayed);
    }

    /// Body records of a live copy, without its `Begin` and `End`. An empty
    /// recording still counts as used by the current submit number.
    pub(crate) fn inline_body(&self, handle: CommandHandle) -> Result<Vec<Body>, Error> {
        if handle.value() == 0 {
            return Err(Error::NullHandle);
        }
        let now = self.submits.load(Ordering::Relaxed);
        let mut inner = self.lock();
        let slot = inner.live_mut(handle)?;
        slot.used_at = now;
        if slot.bytes <= 16 {
            return Ok(Vec::new());
        }
        Ok(strip_ends(&slot.records))
    }

    /// Touch every live handle, wait for `WaitSync` producers, then read
    /// deferred operands into those same copies.
    pub fn submit_prepare(
        &self,
        handles: &[CommandHandle],
        io: &mut impl SubmitIo,
    ) -> Result<(), Error> {
        let now = self.submits.fetch_add(1, Ordering::Relaxed) + 1;
        {
            let mut inner = self.lock();
            for handle in handles {
                inner.touch(*handle, now)?;
            }
        }
        for handle in handles {
            self.walk_live(*handle, 0, io, handles)?;
        }
        for handle in handles {
            self.resolve(*handle, 0, io, &mut Vec::new())?;
        }
        Ok(())
    }

    /// Collect fences, wait outside the table lock, then resolve either the
    /// live copies or private clones made before the wait.
    pub fn submit_prepare_async(
        &self,
        handles: &[CommandHandle],
        io: &mut impl SubmitIo,
    ) -> Result<Vec<CommandHandle>, Error> {
        if self
            .preparing
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            return Err(Error::RecursivePrepare);
        }
        let _guard = PrepareGuard {
            flag: &self.preparing,
        };
        self.prepare_async(handles, io)
    }

    fn prepare_async(
        &self,
        handles: &[CommandHandle],
        io: &mut impl SubmitIo,
    ) -> Result<Vec<CommandHandle>, Error> {
        let snap = {
            let inner = self.lock();
            for handle in handles {
                if !inner.is_live(*handle) {
                    return Err(Error::NotLive);
                }
            }
            let mut snap = HashMap::new();
            for handle in handles {
                inner.snapshot(*handle, 0, &mut snap)?;
            }
            snap
        };
        let mut waits = Vec::new();
        for handle in handles {
            walk_snap(&snap, handle.value(), 0, io, &mut waits, handles)?;
        }
        let private = if waits.is_empty() {
            None
        } else {
            let mut copies = Vec::with_capacity(handles.len());
            for handle in handles {
                let item = snap.get(&handle.value()).ok_or(Error::NotLive)?;
                copies.push(Snap {
                    records: item.records.clone(),
                    bytes: item.bytes,
                    deferred: item.deferred,
                });
            }
            Some(copies)
        };
        for target in &waits {
            io.wait_fence(*target)?;
        }
        let now = self.submits.fetch_add(1, Ordering::Relaxed) + 1;
        let replayed = self.replayed.load(Ordering::Relaxed);
        let paired = {
            let mut inner = self.lock();
            inner.sweep(replayed);
            let mut paired = Vec::with_capacity(handles.len());
            if let Some(copies) = private {
                for (original, item) in handles.iter().zip(copies) {
                    let id = inner.insert_zombie(item.records, item.bytes, item.deferred, now);
                    paired.push((CommandHandle::new(id), *original));
                }
            } else {
                for original in handles {
                    paired.push(inner.clone_or_reuse(*original, now, replayed)?);
                }
            }
            paired
        };
        let mut out = Vec::with_capacity(paired.len());
        for (replay, original) in paired {
            let deferred_count = self.resolve(replay, 0, io, &mut Vec::new())?;
            if replay == original {
                self.set_deferred(replay, if deferred_count > 0 { 2 } else { 1 });
            }
            out.push(replay);
        }
        Ok(out)
    }

    fn walk_live(
        &self,
        handle: CommandHandle,
        depth: i32,
        io: &mut impl SubmitIo,
        submission: &[CommandHandle],
    ) -> Result<(), Error> {
        let records = self.clone_records(handle)?;
        for record in &records {
            match record {
                Body::End => return Ok(()),
                Body::Jump(_) => return Err(Error::Corrupt),
                Body::Call(call) => {
                    if depth >= 16 {
                        return Err(Error::CallDepth);
                    }
                    self.walk_live(
                        CommandHandle::new(call.target.value()),
                        depth + 1,
                        io,
                        submission,
                    )?;
                }
                Body::WaitSync(wait) => one_wait(wait.sync, io, WaitSink::Block, submission)?,
                _ => {}
            }
        }
        Err(Error::Corrupt)
    }

    fn resolve(
        &self,
        handle: CommandHandle,
        depth: i32,
        io: &mut impl SubmitIo,
        stack: &mut Vec<u64>,
    ) -> Result<i32, Error> {
        let id = handle.value();
        if stack.contains(&id) {
            return Err(Error::Corrupt);
        }
        stack.push(id);
        let result = self.resolve_records(handle, depth, io, stack);
        stack.pop();
        result
    }

    fn resolve_records(
        &self,
        handle: CommandHandle,
        depth: i32,
        io: &mut impl SubmitIo,
        stack: &mut Vec<u64>,
    ) -> Result<i32, Error> {
        let mut records = self.clone_records(handle)?;
        let mut deferred_count = 0;
        let mut ended = false;
        for record in &mut records {
            match record {
                Body::End => {
                    ended = true;
                    break;
                }
                Body::Jump(_) => return Err(Error::Corrupt),
                Body::Call(call) => {
                    if depth >= 16 {
                        return Err(Error::CallDepth);
                    }
                    deferred_count += self.resolve(
                        CommandHandle::new(call.target.value()),
                        depth + 1,
                        io,
                        stack,
                    )?;
                }
                Body::PushConst(push) => deferred_count += resolve_push(push, io)?,
                Body::BindTex(bind) | Body::BindImg(bind) | Body::BindSamp(bind) => {
                    deferred_count += resolve_handles(bind, io)?;
                }
                _ => {}
            }
        }
        if !ended {
            return Err(Error::Corrupt);
        }
        self.write_records(handle, records)?;
        Ok(deferred_count)
    }

    fn clone_records(&self, handle: CommandHandle) -> Result<Vec<Body>, Error> {
        self.lock()
            .slots
            .get(&handle.value())
            .map(|slot| slot.records.clone())
            .ok_or(Error::NotLive)
    }

    fn write_records(&self, handle: CommandHandle, records: Vec<Body>) -> Result<(), Error> {
        let mut inner = self.lock();
        let slot = inner.slots.get_mut(&handle.value()).ok_or(Error::NotLive)?;
        slot.records = records;
        Ok(())
    }

    fn set_deferred(&self, handle: CommandHandle, flag: u8) {
        if let Some(slot) = self.lock().slots.get_mut(&handle.value()) {
            slot.deferred = flag;
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|err| err.into_inner())
    }

    #[cfg(test)]
    fn testing_insert_before_end(&self, host: CommandHandle, body: Body) -> Result<(), Error> {
        let mut inner = self.lock();
        let slot = inner.slots.get_mut(&host.value()).ok_or(Error::NotLive)?;
        let Some(end) = slot.records.pop() else {
            return Err(Error::Corrupt);
        };
        if !matches!(end, Body::End) {
            slot.records.push(end);
            return Err(Error::Corrupt);
        }
        slot.bytes = slot.bytes.saturating_add(crate::record::encoded_len(&body));
        slot.records.push(body);
        slot.records.push(Body::End);
        Ok(())
    }
}

impl Default for Recordings {
    fn default() -> Self {
        Self::new()
    }
}

impl Inner {
    fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        id
    }

    fn is_live(&self, handle: CommandHandle) -> bool {
        self.slots
            .get(&handle.value())
            .is_some_and(|slot| slot.live)
    }

    fn live_mut(&mut self, handle: CommandHandle) -> Result<&mut Slot, Error> {
        self.slots
            .get_mut(&handle.value())
            .filter(|slot| slot.live)
            .ok_or(Error::NotLive)
    }

    fn touch(&mut self, handle: CommandHandle, now: u64) -> Result<(), Error> {
        self.live_mut(handle)?.used_at = now;
        Ok(())
    }

    fn snapshot(
        &self,
        handle: CommandHandle,
        depth: i32,
        out: &mut HashMap<u64, Snap>,
    ) -> Result<(), Error> {
        let id = handle.value();
        if out.contains_key(&id) {
            return Ok(());
        }
        let Some(slot) = self.slots.get(&id) else {
            return Err(Error::NotLive);
        };
        let records = slot.records.clone();
        out.insert(
            id,
            Snap {
                records: records.clone(),
                bytes: slot.bytes,
                deferred: slot.deferred,
            },
        );
        for record in &records {
            match record {
                Body::End => break,
                Body::Jump(_) => return Err(Error::Corrupt),
                Body::Call(call) => {
                    if depth >= 16 {
                        return Err(Error::CallDepth);
                    }
                    self.snapshot(CommandHandle::new(call.target.value()), depth + 1, out)?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn release(&mut self, lo: u64, hi: u64, replayed: u64) {
        self.sweep(replayed);
        let first = lo >> COPY_PAGE_SHIFT;
        let last = (hi - 1) >> COPY_PAGE_SHIFT;
        let mut page = first;
        loop {
            let ids = self.pages.get(&page).cloned().unwrap_or_default();
            let mut kept = Vec::new();
            for id in ids {
                let Some(slot) = self.slots.get(&id) else {
                    continue;
                };
                if !(slot.lo < hi && lo < slot.hi) {
                    kept.push(id);
                    continue;
                }
                let used_at = slot.used_at;
                if used_at > replayed {
                    if let Some(slot) = self.slots.get_mut(&id) {
                        slot.live = false;
                    }
                    self.zombies.push(id);
                } else {
                    self.slots.remove(&id);
                }
            }
            if kept.is_empty() {
                self.pages.remove(&page);
            } else {
                self.pages.insert(page, kept);
            }
            if page == last {
                break;
            }
            page += 1;
        }
    }

    fn sweep(&mut self, replayed: u64) {
        let pending = std::mem::take(&mut self.zombies);
        for id in pending {
            let finished = self
                .slots
                .get(&id)
                .map(|slot| slot.used_at <= replayed)
                .unwrap_or(true);
            if finished {
                self.slots.remove(&id);
            } else {
                self.zombies.push(id);
            }
        }
    }

    fn insert_zombie(&mut self, records: Vec<Body>, bytes: u64, deferred: u8, used_at: u64) -> u64 {
        let id = self.alloc_id();
        self.slots.insert(
            id,
            Slot {
                records,
                bytes,
                used_at,
                deferred,
                live: false,
                lo: 0,
                hi: 0,
            },
        );
        self.zombies.push(id);
        id
    }

    fn clone_or_reuse(
        &mut self,
        original: CommandHandle,
        now: u64,
        replayed: u64,
    ) -> Result<(CommandHandle, CommandHandle), Error> {
        let id = original.value();
        let decision = {
            let slot = self
                .slots
                .get(&id)
                .filter(|slot| slot.live)
                .ok_or(Error::NotLive)?;
            if slot.used_at > replayed && slot.used_at != now && slot.deferred != 1 {
                Some((slot.records.clone(), slot.bytes, slot.deferred))
            } else {
                None
            }
        };
        if let Some((records, bytes, deferred)) = decision {
            let new_id = self.insert_zombie(records, bytes, deferred, now);
            Ok((CommandHandle::new(new_id), original))
        } else {
            match self.slots.get_mut(&id) {
                Some(slot) => {
                    slot.used_at = now;
                    Ok((original, original))
                }
                None => Err(Error::NotLive),
            }
        }
    }
}

fn walk_snap(
    snap: &HashMap<u64, Snap>,
    id: u64,
    depth: i32,
    io: &mut impl SubmitIo,
    waits: &mut Vec<u64>,
    submission: &[CommandHandle],
) -> Result<(), Error> {
    let records = snap.get(&id).ok_or(Error::NotLive)?.records.clone();
    for record in &records {
        match record {
            Body::End => return Ok(()),
            Body::Jump(_) => return Err(Error::Corrupt),
            Body::Call(call) => {
                if depth >= 16 {
                    return Err(Error::CallDepth);
                }
                walk_snap(snap, call.target.value(), depth + 1, io, waits, submission)?;
            }
            Body::WaitSync(wait) => one_wait(wait.sync, io, WaitSink::Collect(waits), submission)?,
            _ => {}
        }
    }
    Err(Error::Corrupt)
}

fn one_wait(
    sync: GuestAddr,
    io: &mut impl SubmitIo,
    mut collect: WaitSink<'_>,
    submission: &[CommandHandle],
) -> Result<(), Error> {
    if sync.value() == 0 {
        return Err(Error::InvalidSync);
    }
    let snapshot = io.read_sync(sync)?;
    if snapshot.magic != SYNC_MAGIC || !matches!(snapshot.fenced, 0 | 1 | 3) {
        return Err(Error::InvalidSync);
    }
    let value = if snapshot.fenced == 0 {
        0
    } else {
        snapshot.fence
    };
    if value == 0 || io.defer_wait(submission, value) {
        return Ok(());
    }
    if io.fence_done() >= value {
        return Ok(());
    }
    match &mut collect {
        WaitSink::Collect(waits) => {
            if !waits.contains(&value) {
                waits.push(value);
            }
            Ok(())
        }
        WaitSink::Block => io.wait_fence(value),
    }
}

fn resolve_push(push: &mut PushConstants, io: &mut impl SubmitIo) -> Result<i32, Error> {
    let Operand::Deferred { source, captured } = &mut push.words else {
        return Ok(0);
    };
    let bytes = push.bytes;
    if bytes <= 0 || bytes > 256 || bytes % 4 != 0 {
        return Err(Error::InvalidDeferred);
    }
    let raw = io.read_bytes(*source, bytes as usize)?;
    if raw.len() != bytes as usize {
        return Err(Error::InvalidDeferred);
    }
    store_words(captured, &raw);
    Ok(1)
}

fn resolve_handles(bind: &mut BindHandles, io: &mut impl SubmitIo) -> Result<i32, Error> {
    let Operand::Deferred { source, captured } = &mut bind.handles else {
        return Ok(0);
    };
    if bind.count <= 0 || bind.count > 32 {
        return Ok(0);
    }
    let count = bind.count as usize;
    let values = io.read_handles(*source, count)?;
    if values.len() != count {
        return Err(Error::InvalidDeferred);
    }
    captured[..count].copy_from_slice(&values);
    Ok(1)
}

fn store_words(words: &mut [u32; 64], bytes: &[u8]) {
    for (index, chunk) in bytes.chunks_exact(4).enumerate() {
        if index >= words.len() {
            break;
        }
        let mut buf = [0u8; 4];
        buf.copy_from_slice(chunk);
        words[index] = u32::from_le_bytes(buf);
    }
}

fn strip_ends(records: &[Body]) -> Vec<Body> {
    if records.len() >= 2
        && matches!(records.first(), Some(Body::Begin))
        && matches!(records.last(), Some(Body::End))
    {
        records[1..records.len() - 1].to_vec()
    } else {
        records.to_vec()
    }
}

fn validate(records: &[Body]) -> Result<(), Error> {
    for (index, record) in records.iter().enumerate() {
        match record {
            Body::Jump(_) | Body::Call(_) => return Err(Error::Corrupt),
            Body::End if index + 1 != records.len() => return Err(Error::Corrupt),
            _ => {}
        }
    }
    match records.first() {
        Some(Body::Begin) if matches!(records.last(), Some(Body::End)) => Ok(()),
        _ => Err(Error::Corrupt),
    }
}

#[cfg(test)]
#[path = "recording_tests.rs"]
mod tests;
