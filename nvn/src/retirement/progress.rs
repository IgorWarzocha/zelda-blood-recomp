//! One FIFO of accepted generic releases. A waiter snapshots existing debt;
//! advancing this book means destruction is finished, not bytes granted.
use super::{COHORT_LIMIT, Cohort, Debt, OWNER_LIMIT, RETURN_TAPE_DEBT};
use crate::Error;
use std::{
    collections::VecDeque,
    sync::{Condvar, Mutex},
};

#[derive(Default)]
pub(crate) struct Progress {
    book: Mutex<Book>,
    ready: Condvar,
    changed: Condvar,
}

#[derive(Default)]
struct Book {
    queue: VecDeque<Cohort>,
    accepted: u64,
    finished: u64,
    owners: usize,
    tape_bytes: u64,
    failed: bool,
    closed: bool,
}

pub(crate) struct Ticket {
    seen: u64,
    through: u64,
}

impl Book {
    fn fits(&self, debt: Debt) -> bool {
        self.accepted - self.finished < COHORT_LIMIT as u64
            && self.owners.saturating_add(debt.owners) <= OWNER_LIMIT
            && self.tape_bytes.saturating_add(debt.tape_bytes) <= RETURN_TAPE_DEBT
    }

    fn accept(&mut self, debt: Debt) {
        self.accepted += 1;
        self.owners += debt.owners;
        self.tape_bytes += debt.tape_bytes;
    }

    fn check(&self) -> Result<(), Error> {
        if self.failed {
            Err(Error::Invalid("native retirement worker failed"))
        } else {
            Ok(())
        }
    }
}

impl Progress {
    pub(super) fn offer<F: FnOnce() -> Cohort>(
        &self,
        debt: Debt,
        make: F,
    ) -> Result<(), (F, &'static str)> {
        let mut book = self.book.lock().unwrap();
        if book.failed || book.closed {
            return Err((make, "disconnected"));
        }
        if !book.fits(debt) {
            return Err((make, "backlog"));
        }
        let wake = book.queue.is_empty();
        book.queue.push_back(make());
        book.accept(debt);
        drop(book);
        if wake {
            self.ready.notify_one();
        }
        Ok(())
    }

    pub(super) fn next(&self) -> Option<Cohort> {
        self.ready
            .wait_while(self.book.lock().unwrap(), |book| {
                book.queue.is_empty() && !book.closed
            })
            .unwrap()
            .queue
            .pop_front()
    }

    pub(super) fn close(&self) {
        self.book.lock().unwrap().closed = true;
        self.ready.notify_one();
    }

    pub(crate) fn ticket(&self) -> Result<Option<Ticket>, Error> {
        let book = self.book.lock().unwrap();
        book.check()?;
        Ok((book.finished != book.accepted).then_some(Ticket {
            seen: book.finished,
            through: book.accepted,
        }))
    }

    pub(crate) fn wait_step(&self, ticket: &mut Ticket) -> Result<bool, Error> {
        if ticket.seen == ticket.through {
            return Ok(false);
        }
        let book = self
            .changed
            .wait_while(self.book.lock().unwrap(), |book| {
                !book.failed && book.finished <= ticket.seen
            })
            .unwrap();
        book.check()?;
        ticket.seen = book.finished.min(ticket.through);
        Ok(true)
    }

    pub(super) fn finished(&self, debt: Debt) {
        let mut book = self.book.lock().unwrap();
        book.owners -= debt.owners;
        book.tape_bytes -= debt.tape_bytes;
        book.finished += 1;
        drop(book);
        self.changed.notify_all();
    }
}

pub(super) struct WorkerExit<'a>(Option<&'a Progress>);

impl<'a> WorkerExit<'a> {
    pub(super) fn new(progress: &'a Progress) -> Self {
        Self(Some(progress))
    }

    pub(super) fn drained(&mut self) {
        self.0 = None;
    }
}

impl Drop for WorkerExit<'_> {
    fn drop(&mut self) {
        if let Some(progress) = self.0 {
            let abandoned = {
                let mut book = progress.book.lock().unwrap();
                book.failed = true;
                std::mem::take(&mut book.queue)
            };
            progress.changed.notify_all();
            drop(abandoned);
        }
    }
}
