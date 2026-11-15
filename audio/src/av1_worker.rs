//! Bounded movie decode-ahead. The worker owns compressed bytes and decoder;
//! guest slots/fences are still published by the caller after real completion.
use crate::Error;
use crate::av1_backend::Engine as Decoder;
use crate::av1_decode::PictureOut;
use crate::codec::Packet;
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;
use std::time::Instant;

const INPUTS: usize = 4;
const PICTURES: usize = 3;

pub(crate) struct Picture {
    pub nv12: crate::codec::Pixels,
    pub width: u16,
    pub height: u16,
    pub pts: i64,
    pub end: bool,
}

#[derive(Default)]
struct State {
    input: VecDeque<Packet>,
    output: VecDeque<Picture>,
    busy: bool,
    stopping: bool,
    epoch: u64,
    flushed: u64,
    error: Option<Error>,
    decoded: u64,
    decode_us: u128,
    max_decode_us: u128,
    late_eos: bool,
}

struct Shared {
    state: Mutex<State>,
    wake: Condvar,
}

pub(crate) struct Engine {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
    delivered: u64,
    waited_us: u128,
    late_eos: bool,
}

impl Engine {
    pub(crate) fn open() -> Result<Self, Error> {
        let decoder = Decoder::open()?;
        let shared = Arc::new(Shared {
            state: Mutex::new(State::default()),
            wake: Condvar::new(),
        });
        let worker = shared.clone();
        let thread = std::thread::Builder::new()
            .name("av1-decode".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    run(&worker, decoder)
                }));
                let error = match result {
                    Ok(Ok(())) => None,
                    Ok(Err(error)) => Some(error),
                    Err(_) => Some(Error::Rejected("codec: AV1 decode worker panicked")),
                };
                if let Some(error) = error {
                    let mut state = worker.state.lock().unwrap_or_else(|p| p.into_inner());
                    state.error = Some(error);
                    state.busy = false;
                    worker.wake.notify_all();
                }
            })
            .map_err(|_| Error::Rejected("codec: cannot start AV1 decode worker"))?;
        eprintln!(
            "codec.av1 decode_ahead input_capacity={INPUTS} picture_capacity={PICTURES} publication=real-slot-completion pts=decoder-display-order"
        );
        Ok(Self {
            shared,
            thread: Some(thread),
            delivered: 0,
            waited_us: 0,
            late_eos: false,
        })
    }

    pub(crate) fn flush(&mut self) -> Result<(), Error> {
        let mut state = self.shared.state.lock().map_err(poisoned)?;
        if let Some(error) = state.error {
            return Err(error);
        }
        state.epoch = state
            .epoch
            .checked_add(1)
            .ok_or(Error::Rejected("codec: AV1 decode generation exhausted"))?;
        let epoch = state.epoch;
        state.input.clear();
        state.output.clear();
        state.late_eos = false;
        self.late_eos = false;
        self.shared.wake.notify_all();
        // A lifecycle boundary, not a per-picture drain. An old decode may
        // finish, but its generation can never publish into the flushed movie.
        while state.flushed != epoch {
            if let Some(error) = state.error {
                return Err(error);
            }
            state = self.shared.wake.wait(state).map_err(poisoned)?;
        }
        Ok(())
    }

    pub(crate) fn pictures_ready(&self, count: usize) -> Result<bool, Error> {
        let state = self.shared.state.lock().map_err(poisoned)?;
        if let Some(error) = state.error {
            return Err(error);
        }
        Ok(state.output.len() >= count)
    }

    /// Feed owned packets even with no guest slot waiting. Only consumers wait
    /// for real output; decode and NV12 packing continue alongside earlier GPU
    /// conversion/presentation instead of starting at the next Acquire call.
    pub(crate) fn drain(
        &mut self,
        waiting: usize,
        queue: &mut VecDeque<Packet>,
    ) -> Result<Vec<Picture>, Error> {
        let mut output = Vec::new();
        let mut state = self.shared.state.lock().map_err(poisoned)?;
        loop {
            if let Some(error) = state.error {
                return Err(error);
            }
            while state.input.len() < INPUTS {
                let Some(packet) = queue.pop_front() else {
                    break;
                };
                state.input.push_back(packet);
            }
            while output.len() < waiting {
                let Some(picture) = state.output.pop_front() else {
                    break;
                };
                output.push(picture);
            }
            if state.late_eos {
                if let Some(last) = output.last_mut() {
                    last.end = true;
                    state.late_eos = false;
                }
            }
            self.shared.wake.notify_all();
            if output.len() == waiting
                || (queue.is_empty() && state.input.is_empty() && !state.busy)
            {
                break;
            }
            let started = Instant::now();
            state = self.shared.wake.wait(state).map_err(poisoned)?;
            self.waited_us += started.elapsed().as_micros();
        }
        if !output.is_empty() {
            self.delivered += output.len() as u64;
            if self.delivered.is_power_of_two() {
                eprintln!(
                    "codec.av1 delivered={} decoded={} ready={} queued_packets={} consumer_wait_us={} decode_surface_us={} max_decode_surface_us={} surface=completed-NV12",
                    self.delivered,
                    state.decoded,
                    state.output.len(),
                    state.input.len(),
                    self.waited_us,
                    state.decode_us,
                    state.max_decode_us
                );
            }
        }
        let late = state.late_eos && output.is_empty() && state.output.is_empty();
        if late {
            state.late_eos = false;
        }
        drop(state);
        self.late_eos = late;
        Ok(output)
    }

    /// End-of-stream arrived after the last picture was already returned.
    pub(crate) fn take_late_eos(&mut self) -> bool {
        let late = self.late_eos;
        self.late_eos = false;
        late
    }
}

fn run(shared: &Shared, mut decoder: Decoder) -> Result<(), Error> {
    let mut epoch = 0;
    let mut packets = VecDeque::new();
    let mut runnable = false;
    loop {
        let mut state = shared.state.lock().map_err(poisoned)?;
        if state.stopping {
            return Ok(());
        }
        if state.epoch != epoch {
            epoch = state.epoch;
            drop(state);
            decoder.flush();
            packets.clear();
            runnable = false;
            let mut state = shared.state.lock().map_err(poisoned)?;
            state.busy = false;
            state.flushed = epoch;
            shared.wake.notify_all();
            continue;
        }
        if state.output.len() == PICTURES || (!runnable && state.input.is_empty()) {
            state.busy = runnable;
            shared.wake.notify_all();
            drop(shared.wake.wait(state).map_err(poisoned)?);
            continue;
        }
        while packets.len() < INPUTS {
            let Some(packet) = state.input.pop_front() else {
                break;
            };
            packets.push_back(packet);
        }
        state.busy = true;
        drop(state);
        let started = Instant::now();
        let mut decoded = decoder.drain(1, &mut packets)?;
        let trailing = decoder.take_trailing_eos();
        let decode_us = started.elapsed().as_micros();
        let count = decoded.len();
        let backpressured = decoder.backpressured();
        if count == 0 && !packets.is_empty() && !backpressured {
            return Err(Error::Rejected("codec: packet submitted after AV1 end"));
        }
        if trailing {
            if let Some(last) = decoded.last_mut() {
                last.end = true;
            }
        }
        runnable = count == 1 || !packets.is_empty() || backpressured;
        let pictures: Vec<_> = decoded.into_iter().map(publish).collect();
        let mut state = shared.state.lock().map_err(poisoned)?;
        if state.epoch == epoch {
            state.decode_us += decode_us;
            state.max_decode_us = state.max_decode_us.max(decode_us);
            state.decoded += count as u64;
            state.output.extend(pictures);
            if trailing && count == 0 {
                if let Some(last) = state.output.back_mut() {
                    last.end = true;
                } else {
                    state.late_eos = true;
                }
            }
            state.busy = runnable;
        }
        // A flush invalidates only private pending outputs, never published
        // guest slots. The next iteration resets the decoder before new input.
        shared.wake.notify_all();
        if count == 0 && backpressured {
            // Pinned old Slot clones can outlive a decoder incarnation. Bound
            // retries without blocking flush/stop behind physical ring space.
            // Lease release needs no registry/worker lock and is observed here.
            drop(
                shared
                    .wake
                    .wait_timeout(state, Duration::from_millis(2))
                    .map_err(poisoned)?,
            );
        }
    }
}

fn publish(frame: PictureOut) -> Picture {
    Picture {
        width: frame.image.width,
        height: frame.image.height,
        nv12: frame.image.nv12,
        pts: frame.pts,
        end: frame.end,
    }
}

fn poisoned<T>(_: std::sync::PoisonError<T>) -> Error {
    Error::Rejected("codec: AV1 decode worker lock poisoned")
}

impl Drop for Engine {
    fn drop(&mut self) {
        {
            let mut state = self.shared.state.lock().unwrap_or_else(|p| p.into_inner());
            state.stopping = true;
            self.shared.wake.notify_all();
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl std::fmt::Debug for Engine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("av1-decode-ahead")
    }
}
