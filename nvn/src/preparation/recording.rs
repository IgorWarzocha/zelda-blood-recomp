use super::{Preparation, Shared};
use crate::{
    Error, Program, Recorder, Recording,
    commands::LogicalUse,
    map::{Mapping, Maps},
    program::{Compiled, RecordingMode},
};
use platform::fast_hash::FastHashMap;
use std::{
    cell::RefCell,
    sync::{Arc, atomic::Ordering},
};

const MAX_RECYCLED_USED_CAP: usize = 512;

std::thread_local! {
    static USED_MAP_POOL: RefCell<Option<FastHashMap<u64, Arc<Mapping>>>> = const { RefCell::new(None) };
}

fn take_used_map() -> FastHashMap<u64, Arc<Mapping>> {
    USED_MAP_POOL
        .try_with(|cell| cell.borrow_mut().take())
        .ok()
        .flatten()
        .unwrap_or_default()
}

pub(crate) fn recycle_used_map(mut map: FastHashMap<u64, Arc<Mapping>>) {
    let cap = map.capacity();
    if cap == 0 || cap > MAX_RECYCLED_USED_CAP {
        return;
    }
    map.clear();
    let _ = USED_MAP_POOL.try_with(|cell| {
        let mut slot = cell.borrow_mut();
        if slot.as_ref().is_none_or(|old| old.capacity() < cap) {
            *slot = Some(map);
        }
    });
}

impl Preparation {
    /// The queue-wide dependency has no guest addresses or mapping owner.
    pub fn barrier_program(&self) -> Result<Program, Error> {
        let mut cached = self
            .0
            .barrier
            .lock()
            .map_err(|_| Error::Invalid("native barrier program cache poisoned"))?;
        if let Some(program) = &*cached {
            return Ok(program.clone());
        }
        let mut recording = self.begin_recording();
        recording.barrier();
        let program = self.finish(recording)?;
        *cached = Some(program.clone());
        Ok(program)
    }

    /// Pure dependency sources stay unencoded so ordered issue can carry the
    /// original domain across neighboring source and draw boundaries.
    pub fn barrier_program_scoped(&self, barrier: crate::Barrier) -> Result<Program, Error> {
        let mut cached = self
            .0
            .scoped_barriers
            .lock()
            .map_err(|_| Error::Invalid("native dependency cache poisoned"))?;
        if let Some(at) = cached.iter().position(|(key, _)| *key == barrier) {
            let entry = cached.remove(at).unwrap();
            let result = entry.1.clone();
            cached.push_back(entry);
            return Ok(result);
        }
        let mut recording = self.begin_recording();
        recording.barrier_scoped(barrier);
        let program = self.finish_linkable(recording)?;
        if cached.len() == 32 {
            cached.pop_front();
        }
        cached.push_back((barrier, program.clone()));
        Ok(program)
    }

    pub fn begin_recording(&self) -> Recording {
        Recording {
            timestamp_count: 0,
            ctx: self.context().clone(),
            revision: self.0.mappings.revision(),
            used: take_used_map(),
            recent_mappings: Default::default(),
            ops: Default::default(),
            pending: Vec::new(),
            poisoned: false,
            footprint: crate::footprint::Footprint::new_recording(),
            physical: Vec::new(),
            uploads: Vec::new(),
            upload_ids: Default::default(),
            journal: Default::default(),
            predicate_pieces: Default::default(),
        }
    }

    /// Append only admitted physical operands. Guest-address operations need
    /// the live map and fail on this route instead of resolving a stale copy.
    pub fn record<T>(
        &self,
        owned: &mut Recording,
        record: impl FnOnce(&mut Recorder<'_>) -> Result<T, Error>,
    ) -> Result<T, Error> {
        self.record_mapped(owned, None, record)
    }

    pub(crate) fn record_mapped<T>(
        &self,
        owned: &mut Recording,
        maps: Option<&Maps>,
        record: impl FnOnce(&mut Recorder<'_>) -> Result<T, Error>,
    ) -> Result<T, Error> {
        owned.validate(self.context(), &self.0.mappings)?;
        let detached = maps.is_none();
        let prefix = detached.then(|| {
            (
                owned.timestamp_count,
                owned.ops.len(),
                owned.pending.len(),
                owned.physical.len(),
                owned.physical.last().map(|row| row.access),
                owned.uploads.len(),
            )
        });
        owned.poisoned = true;
        let result = record(&mut Recorder {
            timestamp_ready: self.0.clock.get().is_some(),
            timestamp_count: &mut owned.timestamp_count,
            ctx: self.context(),
            maps,
            uploads: &self.0.uploads,
            astc: &self.0.astc,
            tiling: &self.0.tiling,
            used: &mut owned.used,
            recent_mappings: &mut owned.recent_mappings,
            ops: &mut owned.ops,
            pending: &mut owned.pending,
            footprint: &mut owned.footprint,
            physical: &mut owned.physical,
            prepared_uploads: &mut owned.uploads,
            upload_ids: &mut owned.upload_ids,
            detached: detached.then_some(&mut owned.journal),
        });
        match (result.is_ok(), prefix) {
            (true, Some(_)) => {
                for entry in owned.journal.uses.drain(..) {
                    match entry {
                        LogicalUse::Operand(start, end, read, write, overwrite) => {
                            owned
                                .footprint
                                .use_operand(start, end, read, write, overwrite);
                        }
                        LogicalUse::Group(group) => group.apply_logical(&mut owned.footprint),
                    }
                }
                owned.journal.new_mappings.clear();
                owned.journal.new_inputs.clear();
                owned.poisoned = false;
            }
            (false, Some((timestamps, ops, pending, physical, last, uploads))) => {
                owned.timestamp_count = timestamps;
                owned.ops.truncate(ops);
                owned.pending.truncate(pending);
                owned.physical.truncate(physical);
                if let Some(last) = last {
                    owned.physical.last_mut().unwrap().access = last;
                }
                for receipt in owned.uploads.drain(uploads..) {
                    owned.upload_ids.remove(&(Arc::as_ptr(&receipt) as usize));
                }
                for start in owned.journal.new_mappings.drain(..) {
                    owned.used.remove(&start);
                }
                owned.recent_mappings.clear();
                for key in owned.journal.new_inputs.drain(..) {
                    owned.footprint.forget_group(key);
                }
                owned.journal.uses.clear();
                owned.poisoned = false;
            }
            (true, None) => owned.poisoned = false,
            (false, None) => {}
        }
        result
    }

    pub fn compile(
        &self,
        record: impl FnOnce(&mut Recorder<'_>) -> Result<(), Error>,
    ) -> Result<Program, Error> {
        let mut owned = self.begin_recording();
        self.record(&mut owned, record)?;
        self.finish(owned)
    }
}

/// Retains the original device identity, live mapping epoch and clock/window
/// publication. It cannot resolve new guest addresses, change mappings or submit.
#[derive(Clone)]
pub struct Sealing(Arc<Shared>);

impl Preparation {
    pub fn sealing(&self) -> Sealing {
        Sealing(self.0.clone())
    }

    pub fn finish(&self, owned: Recording) -> Result<Program, Error> {
        finish(&self.0, owned, RecordingMode::Immediate)
    }

    /// Seal immutable sources for ordered queue linking without an eager
    /// command buffer. Explicit standalone sources retain immediate encoding.
    pub fn finish_linkable(&self, owned: Recording) -> Result<Program, Error> {
        finish(&self.0, owned, RecordingMode::Ordered)
    }
}

impl Sealing {
    /// Seal already captured operands for ordered issue. Physical execution and
    /// its current resource admission remain with the original queue consumer.
    pub fn finish_linkable(&self, owned: Recording) -> Result<Program, Error> {
        finish(&self.0, owned, RecordingMode::Ordered)
    }
}

fn finish(owner: &Shared, mut owned: Recording, mode: RecordingMode) -> Result<Program, Error> {
    let admission = owned.validate(&owner.ctx, &owner.mappings);
    let (ready, admission_error) = if matches!(mode, RecordingMode::Immediate) {
        admission?;
        if !owned.pipelines_ready()? {
            return Err(Error::Invalid("recording has an unresolved pipeline"));
        }
        (true, None)
    } else if matches!(owned.pipelines_ready(), Ok(true)) {
        admission?;
        (true, None)
    } else {
        // The unresolved original pipeline remains the earlier fault point.
        (false, admission.err())
    };
    let ops = owned.ops.len() as u64;
    let program = Compiled::finish(
        owned,
        owner.clock.get(),
        owner.window_extent(),
        mode,
        ready,
        admission_error,
    )?;
    owner.ctx.work.ops.fetch_add(ops, Ordering::Relaxed);
    Ok(program)
}
