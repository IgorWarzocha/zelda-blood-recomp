//! A captured packet cohort starts when its original compiler flight publishes.
//! The FIFO head alone promotes a flight or forces a credit-deferred packet job.
use super::{Deferred, Pending, Work, admit};
use std::{
    sync::{Arc, Mutex, Weak},
    task::{Wake, Waker},
};

enum State {
    Captured(Deferred),
    Admitted(Work),
    Taken,
}

pub(super) enum Next {
    Flight(Arc<Pending>),
    Admitted(Work),
}

pub(super) struct Activation {
    state: Arc<Mutex<State>>,
    notify: Arc<FlightWake>,
}

// A compiler can outlive an abandoned reservation. Its notification must not
// pin a device, input owners, recording workers or an unconsumed result.
struct FlightWake(Weak<Mutex<State>>);

impl Wake for FlightWake {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        if let Some(state) = self.0.upgrade() {
            let waker = Waker::from(self.clone());
            advance(&mut state.lock().unwrap(), &waker);
        }
    }
}

impl Activation {
    pub(super) fn new(captured: Deferred) -> Self {
        let state = Arc::new(Mutex::new(State::Captured(captured)));
        let notify = Arc::new(FlightWake(Arc::downgrade(&state)));
        let activation = Self { state, notify };
        activation.advance();
        activation
    }

    pub(super) fn advance(&self) {
        self.notify.wake_by_ref();
    }

    pub(super) fn take_ready(&self) -> Option<Work> {
        let mut state = self.state.lock().unwrap();
        let ready = match &*state {
            State::Admitted(Work::Pending(receipt)) => receipt.ready(),
            State::Admitted(_) => true,
            _ => false,
        };
        if ready {
            let State::Admitted(work) = std::mem::replace(&mut *state, State::Taken) else {
                unreachable!()
            };
            Some(work)
        } else {
            None
        }
    }

    pub(super) fn next(&self) -> Next {
        let mut state = self.state.lock().unwrap();
        if let State::Captured(batch) = &*state {
            let invocation = batch.invocations[batch.next].as_ref().unwrap();
            return Next::Flight(invocation.pending().unwrap().clone());
        }
        let State::Admitted(work) = std::mem::replace(&mut *state, State::Taken) else {
            unreachable!("packet cohort transferred once")
        };
        Next::Admitted(work)
    }
}

impl Drop for Activation {
    fn drop(&mut self) {
        // Serialize with a racing wake, then cancel unstarted deferred work
        // or drain the queued receipt outside the activation lock.
        let prior = std::mem::replace(&mut *self.state.lock().unwrap(), State::Taken);
        if let State::Admitted(Work::Pending(receipt)) = prior {
            receipt.cancel_deferred();
        }
    }
}

fn advance(state: &mut State, waker: &Waker) {
    let State::Captured(batch) = state else {
        return;
    };
    let mut failure = None;
    while let Some(slot) = batch.invocations.get(batch.next) {
        if let Some(invocation) = slot {
            if let Some(pending) = invocation.pending()
                && !pending.ready()
                && (batch.subscribed || !pending.subscribe_capture(waker))
            {
                batch.subscribed = true;
                return;
            }
            batch.subscribed = false;
            if let Err(error) = invocation.captured(batch.device.caps()) {
                failure = Some(error);
                break;
            }
        }
        batch.next += 1;
    }
    let State::Captured(batch) = std::mem::replace(state, State::Taken) else {
        unreachable!()
    };
    // Enqueue with ordinary bounded pool credits. Under pressure admit()
    // stores the original job for its ordered head; this wake never runs it.
    *state = State::Admitted(admit(
        failure.or(batch.tail_fault),
        &batch.records,
        batch.invocations,
        batch.native,
        batch.device,
    ));
}
