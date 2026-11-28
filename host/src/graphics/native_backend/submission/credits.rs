//! Bounded preparation admission, separate from physical submission lifetime.
//! One credit per live queue incarnation is protected from unrelated backlog.
use super::fault;
use crate::fault::BootFault;
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

// Retain the previous common capacity for successors. The total is bounded by
// this budget plus one head for each queue with outstanding preparation.
const MAX_SHARED_JOBS: usize = 256;

#[derive(Default)]
struct State {
    jobs: BTreeMap<u32, usize>,
    shared: usize,
    shared_limit: usize,
    next_ticket: u64,
    waiters: VecDeque<(u64, u32)>,
    closed: bool,
}

impl State {
    fn eligible(&self, queue: u32, ticket: Option<u64>) -> bool {
        let head = !self.jobs.contains_key(&queue);
        if !head && self.shared >= self.shared_limit {
            return false;
        }
        // A free head competes only with earlier requests for the same
        // incarnation. Shared slots go to the oldest eligible backlog request.
        !self
            .waiters
            .iter()
            .take_while(|(id, _)| Some(*id) != ticket)
            .any(|&(_, waiting)| waiting == queue || (!head && self.jobs.contains_key(&waiting)))
    }

    fn trace(&self, edge: &str, queue: u32, ticket: Option<u64>) {
        platform::frame_trace::event(
            "nvn_submit_credit",
            format_args!(
                "edge={edge} queue_identity={queue} ticket={ticket:?} queue_jobs={} heads={} shared_jobs={} shared_limit={} waiters={}",
                self.jobs.get(&queue).copied().unwrap_or(0),
                self.jobs.len(),
                self.shared,
                self.shared_limit,
                self.waiters.len()
            ),
        );
    }

    fn grant(&mut self, queue: u32) {
        let count = self.jobs.entry(queue).or_default();
        if *count != 0 {
            self.shared += 1;
        }
        *count += 1;
    }

    fn release(&mut self, queue: u32) {
        let count = self
            .jobs
            .get_mut(&queue)
            .expect("original preparation credit");
        *count -= 1;
        if *count == 0 {
            self.jobs.remove(&queue);
        } else {
            // The next retained job becomes the head, regardless of which
            // particular credit retired. No physical completion is implied.
            self.shared -= 1;
        }
    }
}

pub(super) struct Credits {
    state: Mutex<State>,
    changed: Condvar,
    renderer: vk::graphics::RetainedDevice,
    pressure_limit: usize,
    attempts: AtomicUsize,
}

impl Credits {
    pub(super) fn new(renderer: vk::graphics::RetainedDevice) -> Self {
        Self {
            state: Mutex::new(State {
                shared_limit: MAX_SHARED_JOBS,
                ..State::default()
            }),
            changed: Condvar::new(),
            renderer,
            pressure_limit: std::thread::available_parallelism()
                .map_or(1, usize::from)
                .min(MAX_SHARED_JOBS),
            attempts: AtomicUsize::new(0),
        }
    }

    /// Sample outside GuestDevice, metadata and the credit state lock.
    /// A tight reserve reduces speculative successors, never a queue head.
    pub(super) fn refresh_if_due(&self) -> Result<(), BootFault> {
        if self
            .attempts
            .fetch_add(1, Ordering::Relaxed)
            .is_multiple_of(16)
        {
            self.refresh()?;
        }
        Ok(())
    }

    fn refresh(&self) -> Result<(), BootFault> {
        let spare = self.renderer.runtime_speculation_headroom();
        let limit = if spare == Some(0) {
            self.pressure_limit
        } else {
            MAX_SHARED_JOBS
        };
        let mut state = self.state.lock().map_err(fault)?;
        if state.shared_limit != limit {
            state.shared_limit = limit;
            platform::frame_trace::event(
                "nvn_submit_credit",
                format_args!(
                    "edge=limit shared_limit={limit} shared_jobs={} heads={} reserve_spare={spare:?}",
                    state.shared,
                    state.jobs.len()
                ),
            );
            drop(state);
            self.changed.notify_all();
        }
        Ok(())
    }

    /// Never block here: the caller still owns the ordered admission boundary.
    pub(super) fn request(
        self: &Arc<Self>,
        queue: u32,
        mut previous: Option<Waiter>,
    ) -> Result<Result<Credit, Waiter>, BootFault> {
        if previous
            .as_ref()
            .is_some_and(|waiter| waiter.queue != queue)
        {
            return Err(fault("NVN queue replaced while awaiting admission"));
        }
        let mut state = self.state.lock().map_err(fault)?;
        if state.closed {
            return Err(fault("native NVN preparation admission closed"));
        }
        let ticket = previous.as_ref().and_then(|waiter| waiter.ticket);
        if state.eligible(queue, ticket) {
            if let Some(mut waiter) = previous.take() {
                state.waiters.retain(|&(id, _)| Some(id) != ticket);
                waiter.ticket = None;
            }
            let edge = if state.jobs.contains_key(&queue) {
                "shared-grant"
            } else {
                "head-grant"
            };
            state.grant(queue);
            state.trace(edge, queue, ticket);
            let notify = !state.waiters.is_empty();
            drop(state);
            if notify {
                self.changed.notify_all();
            }
            return Ok(Ok(Credit {
                owner: self.clone(),
                queue,
            }));
        }
        if let Some(waiter) = previous {
            return Ok(Err(waiter));
        }
        let ticket = state.next_ticket;
        state.next_ticket = ticket
            .checked_add(1)
            .ok_or_else(|| fault("native NVN preparation credit tickets exhausted"))?;
        state.waiters.push_back((ticket, queue));
        state.trace("park", queue, Some(ticket));
        Ok(Err(Waiter {
            owner: self.clone(),
            queue,
            ticket: Some(ticket),
        }))
    }

    pub(super) fn close(&self) {
        self.state.lock().unwrap().closed = true;
        self.changed.notify_all();
    }
}

pub(super) struct Waiter {
    owner: Arc<Credits>,
    queue: u32,
    ticket: Option<u64>,
}

impl Waiter {
    /// Wake for an eligible retry, without granting or removing the ticket.
    /// Only the original queue admission may consume it and publish order.
    pub(super) fn wait_ready(&self) -> Result<(), BootFault> {
        let owner = &self.owner;
        let ticket = self.ticket.expect("live preparation credit request");
        let mut state = owner.state.lock().map_err(fault)?;
        let _span = (!state.closed && !state.eligible(self.queue, Some(ticket))).then(|| {
            platform::frame_trace::Span::begin(
                "nvn_preparation_owner_wait",
                format_args!(
                    "role=submit_credit queue_identity={} ticket={ticket} shared_jobs={} queue_jobs={} waiters={}",
                    self.queue,
                    state.shared,
                    state.jobs.get(&self.queue).copied().unwrap_or(0),
                    state.waiters.len(),
                ),
            )
        });
        while !state.closed && !state.eligible(self.queue, Some(ticket)) {
            if state.shared_limit < MAX_SHARED_JOBS {
                // Actual external memory pressure may recede without a job
                // retiring. Only this pressure-limited case needs a recheck.
                let (next, timeout) = owner
                    .changed
                    .wait_timeout(state, Duration::from_millis(250))
                    .map_err(fault)?;
                state = next;
                if timeout.timed_out() {
                    drop(state);
                    owner.refresh()?;
                    state = owner.state.lock().map_err(fault)?;
                }
            } else {
                state = owner.changed.wait(state).map_err(fault)?;
            }
        }
        if state.closed {
            return Err(fault("native NVN preparation admission closed"));
        }
        Ok(())
    }
}

impl Drop for Waiter {
    fn drop(&mut self) {
        if let Some(ticket) = self.ticket.take() {
            let mut state = self.owner.state.lock().unwrap_or_else(|e| e.into_inner());
            state.waiters.retain(|&(id, _)| id != ticket);
            drop(state);
            self.owner.changed.notify_all();
        }
    }
}

pub(super) struct Credit {
    owner: Arc<Credits>,
    queue: u32,
}

impl Drop for Credit {
    fn drop(&mut self) {
        let mut state = self.owner.state.lock().unwrap_or_else(|e| e.into_inner());
        state.release(self.queue);
        state.trace("release", self.queue, None);
        let notify = !state.waiters.is_empty();
        drop(state);
        if notify {
            self.owner.changed.notify_all();
        }
    }
}
