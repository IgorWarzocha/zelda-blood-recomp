//! Packet ownership, mutation progress and CPU acquire reconciliation.
use super::*;
use crate::native::DeviceSession;

impl Packet {
    pub(in crate::native::asynchronous) fn set_buffer_declarations(
        &mut self,
        mut declarations: Declarations,
    ) {
        declarations.finish(self);
        if declarations.retained_len() != 0 {
            self.declarations = Some(Arc::new(declarations));
        }
    }

    pub(super) fn apply_mutation(&mut self, event: &crate::native::provenance::Mutation) {
        for i in self
            .index
            .overlapping(event.serial, event.offset, event.size)
        {
            self.ranges[i].invalidate(
                event.offset,
                event.size,
                event.ticket < self.ticket,
                event.facts(),
            );
        }
    }

    fn reconcile(&mut self, visibility: &Visibility) {
        for event in visibility.writes_after(self.applied_epoch) {
            self.apply_mutation(event);
        }
        self.applied_epoch = visibility.epoch;
    }

    pub(super) fn storage_unavailable(
        &mut self,
        range: crate::native::replay::Range,
        error: Error,
    ) {
        use std::sync::atomic::{AtomicU64, Ordering};
        static MISSING: AtomicU64 = AtomicU64::new(0);
        let n = MISSING.fetch_add(1, Ordering::Relaxed) + 1;
        if n.is_power_of_two() {
            eprintln!(
                "nvn: queued buffer candidate unavailable count={n} address={:#x} size={:#x}; retained failure defers to actual resource selection, guarded alternatives still require an executed GPU fault: {error:?}",
                range.address, range.size
            );
        }
        self.missing_storage.push(range, error);
    }

    pub(in crate::native::asynchronous) fn retained_len(
        &self,
        sources: &mut std::collections::HashSet<usize>,
    ) -> usize {
        self.index.retained_len()
            + self
                .declarations
                .as_ref()
                .map_or(0, |rows| rows.retained_len())
            + self.native_roots.retained_len()
            + self.target_checkpoint.as_ref().map_or(0, |checkpoint| {
                if sources.insert(std::sync::Arc::as_ptr(checkpoint) as usize) {
                    checkpoint.retained_len(sources)
                } else {
                    0
                }
            })
            + self
                .ranges
                .iter()
                .map(|r| {
                    let source = std::sync::Arc::as_ptr(&r.bytes.bytes) as usize;
                    (r.invalid.len() + r.cpu_changed.len())
                        * std::mem::size_of::<std::ops::Range<usize>>()
                        + if sources.insert(source) {
                            r.bytes.bytes.len()
                        } else {
                            0
                        }
                })
                .sum::<usize>()
    }

    pub(in crate::native::asynchronous) fn epoch(&self) -> u64 {
        self.epoch
    }
    pub(in crate::native::asynchronous) fn len(&self) -> usize {
        self.ranges.iter().map(|r| r.bytes.len()).sum()
    }
}
impl DeviceSession {
    pub(in crate::native::asynchronous) fn input_capture_epoch(&self) -> Result<u64, Error> {
        Ok(self
            .shared
            .sync
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?
            .epoch)
    }

    pub(in crate::native) fn acquire_uniforms(&self, epoch: u64) -> Result<(), Error> {
        let mut v = self
            .shared
            .sync
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?;
        let read_epoch = v.epoch;
        let Some(p) = &v.active else {
            return Ok(());
        };
        if epoch <= p.cpu_epoch {
            return Ok(());
        }
        v.input_receipts = None;
        v.image_table_cut = None;
        let mut p = v.active.take().ok_or(Error::Argument)?;
        drop(v);
        // Never hold visibility across AddressSpace/backing reads. A GPU write
        // during the copy remains in history and invalidates its exact aliases.
        let refreshed = self.renew_cpu_sources(&mut p.ranges).and_then(|changed| {
            if p.native_roots.has_deferred_targets() {
                self.checkpoint_native_packet(&mut p)?;
            }
            Ok(changed)
        });
        let mut v = self
            .shared
            .sync
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?;
        if let Ok(changed_layout) = &refreshed {
            if *changed_layout {
                p.index = index::Index::build(&p.ranges);
            }
            p.cpu_epoch = epoch;
            p.native_input_lifetime = Default::default();
            p.epoch = read_epoch;
            // Renewal cleared old invalidations. Reconcile the entire copy
            // window, not just events newer than the previous applied mark.
            p.applied_epoch = read_epoch;
        }
        p.reconcile(&v);
        v.active = Some(p);
        refreshed.map(|_| ())
    }

    pub(in crate::native::asynchronous) fn adopt_packet(&self, mut p: Packet) -> Result<(), Error> {
        let mut v = self
            .shared
            .sync
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?;
        v.image_table_cut = None;
        p.reconcile(&v);
        v.input_receipts = None;
        v.active = Some(p);
        Ok(())
    }

    pub(in crate::native::asynchronous) fn release_packet(&self) -> Result<Packet, Error> {
        let mut visibility = self
            .shared
            .sync
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?;
        visibility.input_receipts = None;
        visibility.image_table_cut = None;
        visibility.active.take().ok_or(Error::Argument)
    }
}
impl Runtime {
    pub(in crate::native::asynchronous) fn prune_writes(&self) -> Result<(), Error> {
        let oldest = self
            .asynchronous
            .queues
            .values()
            .flat_map(|q| q.jobs.iter())
            .map(|j| j.packet.epoch)
            .chain(self.asynchronous.recording_packet_epoch)
            .chain(self.asynchronous.capturing.map(|(_, epoch)| epoch))
            .min();
        let mut v = self
            .shared
            .sync
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?;
        if let Some(epoch) = oldest {
            let end = v.writes.partition_point(|w| w.epoch <= epoch);
            v.writes.drain(..end);
        } else {
            v.writes.clear();
        }
        Ok(())
    }
}
