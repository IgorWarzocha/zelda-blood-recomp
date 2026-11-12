//! Submit preparation.
//!
//! Synchronous preparation marks the handles used, waits for each `WaitSync`
//! as the walk reaches it, then reads deferred operands into those copies.
//! Asynchronous preparation snapshots first. A pending fence waits on private
//! copies made before the wait. Otherwise a copy is cloned only when an
//! earlier submit has not been replayed and deferred operands are not already
//! known to be absent.

use std::collections::HashMap;
use std::sync::atomic::Ordering;

use super::io::SubmitIo;
use super::resolve::{resolve, walk_live, walk_snap};
use super::table::{Inner, Recordings, Snap};
use crate::record::{Body, CommandHandle, Error};

struct PrepareGuard<'a> {
    flag: &'a std::sync::atomic::AtomicBool,
}

impl Drop for PrepareGuard<'_> {
    fn drop(&mut self) {
        self.flag.store(false, Ordering::Release);
    }
}

impl Recordings {
    /// Touch every live handle, wait, then read deferred operands in place.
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
            walk_live(self, *handle, 0, io, handles)?;
        }
        for handle in handles {
            resolve(self, *handle, 0, io, &mut Vec::new())?;
        }
        Ok(())
    }

    /// Collect fences, wait outside the table lock, then resolve the live copy
    /// or a private clone taken before the wait.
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
        let replayed = self.replayed();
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
            let deferred_count = resolve(self, replay, 0, io, &mut Vec::new())?;
            if replay == original {
                self.set_deferred(replay, if deferred_count > 0 { 2 } else { 1 });
            }
            out.push(replay);
        }
        Ok(out)
    }
}

impl Inner {
    pub(super) fn touch(&mut self, handle: CommandHandle, now: u64) -> Result<(), Error> {
        self.live_mut(handle)?.used_at = now;
        Ok(())
    }

    pub(super) fn snapshot(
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
        let records = slot.records.to_vec();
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
}
