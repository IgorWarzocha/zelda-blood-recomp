//! Ready prefixes run at the original reservation's exact FIFO position.
//! Empty observation, publication and close share one progress owner.
use super::super::{list::Native, schedule::Prefix, sync::SyncPlan};
use super::*;
use crate::graphics::guest_memory::PoolUse;
use std::sync::{Mutex, MutexGuard};

pub(in crate::graphics::guest_commands) enum Published {
    Prefix(Prefix),
    Waiting,
    Closed,
    Cancelled,
    Failed(BootFault),
}

#[derive(Default)]
struct Inbox {
    prefixes: VecDeque<Prefix>,
    waiting: bool,
    closed: bool,
    cancelled: bool,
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
        ordinal: usize,
        trace: bool,
    ) -> Result<(usize, bool, Option<u64>), BootFault> {
        let (queued, wake, published_ns) = {
            let mut inbox = self.lock()?;
            if inbox.closed {
                return Err(fault(
                    "NVN prepared fragment published after reservation close",
                ));
            }
            // Admission precedes fence publication. Once constructed, this
            // prefix has an infallible insertion into its owned FIFO.
            let prefix = Prefix::new(native, syncs, self.end.trace_key(), ordinal)?;
            inbox.prefixes.push_back(prefix);
            (
                inbox.prefixes.len(),
                std::mem::take(&mut inbox.waiting),
                trace.then(platform::frame_trace::now_ns),
            )
        };
        // Admission wakes the issuer for a new reservation. Afterward only an
        // issuer that observed an empty inbox needs a new wake. A prefix behind
        // an active operation cannot resolve that operation's dependency.
        if wake {
            self.wake.notify();
        }
        Ok((queued, wake, published_ns))
    }

    pub(in crate::graphics::guest_commands) fn next(&self) -> Result<Published, BootFault> {
        let mut inbox = self.lock()?;
        Ok(if let Some(prefix) = inbox.prefixes.pop_front() {
            Published::Prefix(prefix)
        } else if let Some(error) = &inbox.failure {
            Published::Failed(error.clone())
        } else if inbox.cancelled {
            Published::Cancelled
        } else if inbox.closed {
            Published::Closed
        } else {
            inbox.waiting = true;
            Published::Waiting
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

    /// Guest and issue owners have retired. Preserve any published prefix and
    /// prior terminal fault; an unissued end remains unsuccessful.
    pub(super) fn cancel(&self) -> Result<(), BootFault> {
        {
            let mut inbox = self.lock()?;
            if !inbox.closed {
                inbox.closed = true;
                inbox.cancelled = true;
            }
        }
        self.wake.notify();
        Ok(())
    }

    pub(in crate::graphics::guest_commands) fn cut(
        &self,
        query: &PoolUse<'_>,
    ) -> Result<Option<super::super::PoolIssue>, BootFault> {
        // Pool retirement holds the metadata writer, so every earlier producer
        // has finished. Include prefixes not yet taken by the issue cursor.
        for prefix in self.lock()?.prefixes.iter_mut().rev() {
            if let Some(issue) = prefix.cut(query)? {
                return Ok(Some(issue));
            }
        }
        Ok(None)
    }
}
