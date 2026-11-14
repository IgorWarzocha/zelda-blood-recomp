//! Service-specific waits retain their endpoint without retaining process locks.
use crate::{
    Error, IPC_MSG_BYTES, Response, ResultCode, Service, ServiceOutput, ServiceWork, SessionStore,
};
use kernel::Kernel;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

pub enum SyncStep {
    Complete(ResultCode),
    Work(SyncWork),
    Wait(SyncWait),
}

pub(crate) struct Flight {
    result: Mutex<Option<Result<(), Error>>>,
    changed: Condvar,
}

impl Flight {
    fn finish(&self, result: Result<(), Error>) {
        let mut state = self
            .result
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if state.is_none() {
            *state = Some(result);
            self.changed.notify_all();
        }
    }
}

/// Same-endpoint callers wait outside Kernel and SessionStore, then retry
/// admission with their original request. Notification supplies no IPC result.
pub struct SyncWait(Arc<Flight>);

impl SyncWait {
    pub fn wait_timeout(&self, timeout: Duration) -> Result<bool, Error> {
        let state = self.0.result.lock().map_err(|_| poisoned())?;
        let (state, _) = self
            .0
            .changed
            .wait_timeout_while(state, timeout, |result| result.is_none())
            .map_err(|_| poisoned())?;
        match &*state {
            Some(result) => result.clone().map(|()| true),
            None => Ok(false),
        }
    }
}

pub(crate) struct Loan {
    root: u64,
    target: u64,
    flight: Arc<Flight>,
    finished: bool,
}

impl Loan {
    fn finish(&mut self, result: Result<(), Error>) {
        self.flight.finish(result);
        self.finished = true;
    }
}

impl Drop for Loan {
    fn drop(&mut self) {
        if !self.finished {
            self.flight
                .finish(Err(Error::Fatal("IPC prepared request abandoned")));
        }
    }
}

pub(crate) struct ReplyMode {
    pub tipc: bool,
    pub domain: bool,
    pub service: &'static str,
    pub command: u32,
}

/// Execute once outside Kernel and SessionStore. Always pass the returned
/// completion to finish_sync, including a failed backend result.
pub struct SyncWork {
    loan: Loan,
    object: Box<dyn Service>,
    work: Box<dyn ServiceWork>,
    reply: ReplyMode,
}

pub struct SyncCompletion {
    loan: Loan,
    object: Box<dyn Service>,
    result: Result<ServiceOutput, Error>,
    reply: ReplyMode,
}

impl SyncWork {
    pub(crate) fn new(
        loan: Loan,
        object: Box<dyn Service>,
        work: Box<dyn ServiceWork>,
        reply: ReplyMode,
    ) -> Self {
        Self {
            loan,
            object,
            work,
            reply,
        }
    }

    pub fn execute(self) -> SyncCompletion {
        let Self {
            loan,
            object,
            work,
            reply,
        } = self;
        let result = work.execute();
        SyncCompletion {
            loan,
            object,
            result,
            reply,
        }
    }
}

impl SessionStore {
    pub(crate) fn pending_sync(&self, mut id: u64) -> Option<SyncWait> {
        loop {
            if let Some(flight) = self.inflight.get(&id) {
                return Some(SyncWait(flight.clone()));
            }
            id = self.sessions.get(&id)?.delegate?;
        }
    }

    pub(crate) fn loan_sync(&mut self, root: u64, target: u64) -> Result<Loan, Error> {
        let mut ids = vec![root];
        if target != root {
            ids.push(target);
        }
        for id in &ids {
            self.sessions
                .get(id)
                .ok_or(Error::BadHandle)?
                .refs
                .checked_add(1)
                .ok_or(Error::ResourceLimit)?;
            if self.inflight.contains_key(id) {
                return Err(Error::Fatal("IPC endpoint loan overlaps"));
            }
        }
        let flight = Arc::new(Flight {
            result: Mutex::new(None),
            changed: Condvar::new(),
        });
        for id in ids {
            self.sessions
                .get_mut(&id)
                .expect("retained IPC endpoint")
                .refs += 1;
            self.inflight.insert(id, flight.clone());
        }
        Ok(Loan {
            root,
            target,
            flight,
            finished: false,
        })
    }

    /// Publish the exact owned output and finish the original transport frame.
    /// This is terminal: it returns ResultCode or the original error, never
    /// another Work step. Hold Kernel and SessionStore only for this phase.
    pub fn finish_sync(
        &mut self,
        completion: SyncCompletion,
        message: &mut [u8; IPC_MSG_BYTES],
        kernel: &mut Kernel,
    ) -> Result<ResultCode, Error> {
        let SyncCompletion {
            mut loan,
            object,
            result,
            reply,
        } = completion;
        for id in [loan.root, loan.target] {
            if !self
                .inflight
                .get(&id)
                .is_some_and(|flight| Arc::ptr_eq(flight, &loan.flight))
            {
                return Err(Error::Fatal(
                    "IPC completion belongs to another endpoint loan",
                ));
            }
        }
        if self.objects.contains_key(&loan.target) {
            return Err(Error::Fatal("IPC loaned service object replaced"));
        }
        self.drain_closed(kernel);
        self.objects.insert(loan.target, object);
        let result = (|| {
            let output =
                result.map_err(|error| command_error(error, reply.service, reply.command))?;
            let mut response = Response::default();
            output.publish(kernel, &mut response)?;
            self.finish_response(
                loan.root,
                message,
                kernel,
                &mut response,
                reply.tipc,
                reply.domain,
            )
        })();
        self.inflight.remove(&loan.root);
        self.inflight.remove(&loan.target);
        // The original endpoint and resolved service outlive backend execution,
        // guest writes, handle validation and response encoding, even if a
        // concurrent CloseHandle/domain close released all caller references.
        self.release(loan.root);
        if loan.target != loan.root {
            self.release(loan.target);
        }
        loan.finish(result.as_ref().map(|_| ()).map_err(|error| error.clone()));
        result
    }
}

pub(crate) fn command_error(error: Error, service: &'static str, command: u32) -> Error {
    match error {
        Error::Unimplemented => Error::UnknownCommand { service, command },
        other => other,
    }
}

fn poisoned() -> Error {
    Error::Fatal("IPC prepared request state poisoned")
}
