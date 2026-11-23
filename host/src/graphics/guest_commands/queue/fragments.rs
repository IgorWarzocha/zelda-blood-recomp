//! Ready prefixes belong to the original reservation until the issue worker
//! transfers them into that exact FIFO position. Closing and empty observation
//! share one owner, so a final publication cannot be overtaken by its end.
use super::super::{list::Native, schedule::Batch, sync::SyncPlan};
use super::*;
use crate::graphics::guest_memory::PoolUse;
use std::sync::{Mutex, MutexGuard};

pub(in crate::graphics::guest_commands) enum Fragment {
    Batch(Batch),
    Waiting,
    Closed,
    Failed(BootFault),
}

#[derive(Default)]
struct Inbox {
    batches: VecDeque<Batch>,
    closed: bool,
    failure: Option<BootFault>,
}

pub(in crate::graphics::guest_commands) struct Reservation {
    pub end: Issue,
    inbox: Mutex<Inbox>,
    wake: Arc<crate::native_threads::Wake>,
}

impl Reservation {
    pub(super) fn new(wake: Arc<crate::native_threads::Wake>) -> Arc<Self> {
        Arc::new(Self {
            end: Issue::pending(),
            inbox: Mutex::default(),
            wake,
        })
    }

    fn lock(&self) -> Result<MutexGuard<'_, Inbox>, BootFault> {
        self.inbox
            .lock()
            .map_err(|_| fault("NVN prepared fragment inbox poisoned"))
    }

    pub(super) fn publish(
        &self,
        native: Arc<Native>,
        syncs: &mut SyncPlan,
        trace: bool,
    ) -> Result<(usize, usize, Option<u64>), BootFault> {
        let receipt = {
            let mut inbox = self.lock()?;
            if inbox.closed {
                return Err(fault(
                    "NVN prepared fragment published after reservation close",
                ));
            }
            // Admission precedes fence publication. Once constructed, this
            // batch has an infallible insertion into its owned FIFO.
            let batch = Batch::new(vec![native], syncs, self.end.trace_key())?;
            let fragment = batch.end.trace_key();
            inbox.batches.push_back(batch);
            (
                fragment,
                inbox.batches.len(),
                trace.then(platform::frame_trace::now_ns),
            )
        };
        self.wake.notify();
        Ok(receipt)
    }

    pub(in crate::graphics::guest_commands) fn next(&self) -> Result<Fragment, BootFault> {
        let mut inbox = self.lock()?;
        Ok(if let Some(batch) = inbox.batches.pop_front() {
            Fragment::Batch(batch)
        } else if let Some(error) = &inbox.failure {
            Fragment::Failed(error.clone())
        } else if inbox.closed {
            Fragment::Closed
        } else {
            Fragment::Waiting
        })
    }

    pub(super) fn close(&self, failure: Option<BootFault>) -> Result<(), BootFault> {
        {
            let mut inbox = self.lock()?;
            inbox.closed = true;
            inbox.failure = failure;
        }
        self.wake.notify();
        Ok(())
    }

    pub(in crate::graphics::guest_commands) fn cut(
        &self,
        query: &PoolUse<'_>,
    ) -> Result<Option<super::super::PoolIssue>, BootFault> {
        // Pool retirement holds the metadata writer, so every earlier producer
        // has finished. Scan even prefixes not yet moved to Queue::work.
        for batch in self.lock()?.batches.iter_mut().rev() {
            if let Some(issue) = batch.cut(query)? {
                return Ok(Some(issue));
            }
        }
        Ok(None)
    }
}
