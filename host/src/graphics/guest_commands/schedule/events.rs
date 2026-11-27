//! Recorded event signals stay on the native queue. A current known producer
//! can satisfy a GPU wait through its real retained receipt; CPU observers and
//! unproved/external conditions keep canonical publication and the original wait.
use super::super::events::{Action, matches_wait};
use super::super::prefix_trace;
use super::*;
use crate::graphics::guest_memory::{EventValue, EventWord};
use std::time::{Duration, Instant};

pub(super) struct Origin {
    pub reservation: usize,
    pub fragment: usize,
    pub point: usize,
}

pub(super) struct Edge {
    origin: Origin,
    word: u64,
    backing: u64,
    physical: u64,
    value: u32,
    operation: &'static str,
    producer: Option<u64>,
    observed: Option<u32>,
    wrap: Option<bool>,
}

impl Edge {
    pub fn signal_address(&self) -> Option<u64> {
        (self.operation != "wait").then_some(self.physical)
    }

    pub fn accepted(&mut self, receipt: &nvn::Submission) {
        if let Some(address) = self.signal_address() {
            self.producer = receipt.event_receipt(address).map(nvn::Submission::value);
        }
    }

    pub fn report(&self, edge: &str, queue: u32, batch: Option<u64>, status: &str) {
        let Origin {
            reservation,
            fragment,
            point,
        } = self.origin;
        prefix_trace::event(format_args!(
            "edge={edge} queue_identity={queue} reservation={reservation} fragment={fragment} point={point} operation={} word={} backing={} value={} producer={:?} batch={batch:?} status={status} physical={} observed={:?} wrap={:?}",
            self.operation,
            self.word,
            self.backing,
            self.value,
            self.producer,
            self.physical,
            self.observed,
            self.wrap,
        ));
    }
}

impl Origin {
    fn edge(
        self,
        word: &EventWord,
        value: u32,
        operation: &'static str,
        producer: Option<u64>,
        observed: Option<u32>,
        wrap: Option<bool>,
    ) -> Edge {
        Edge {
            origin: self,
            word: word.address(),
            backing: word.backing_serial(),
            physical: word.physical_address(),
            value,
            operation,
            producer,
            observed,
            wrap,
        }
    }
}

/// Diagnostic state belongs to one original queue and never authorizes work.
/// Only existing false/unknown condition rechecks consult it; no timer or new
/// wakeup is installed. Successful progress clears the current condition.
#[derive(Default)]
pub(in crate::graphics::guest_commands) struct DelayedWait {
    started: Option<Instant>,
    checks: u64,
    next: usize,
    reports: u8,
}

impl DelayedWait {
    fn clear(&mut self) {
        self.started = None;
        self.checks = 0;
        self.next = 0;
    }

    fn observe(&mut self) -> Option<(u128, u64)> {
        const AFTER: [Duration; 3] = [
            Duration::from_secs(1),
            Duration::from_secs(5),
            Duration::from_secs(30),
        ];
        if self.reports >= 16 {
            return None;
        }
        let after = AFTER.get(self.next)?;
        let started = self.started.get_or_insert_with(Instant::now);
        self.checks = self.checks.saturating_add(1);
        let elapsed = started.elapsed();
        if elapsed < *after {
            return None;
        }
        self.next += 1;
        self.reports += 1;
        Some((elapsed.as_millis(), self.checks))
    }
}

fn blocked(
    queue: &mut Queue,
    gpu: &Gpu<'_>,
    word: &EventWord,
    expected: u32,
    wrap: bool,
    current: Option<u32>,
    source: &str,
    producer: Option<(u64, bool)>,
) {
    let Some((elapsed_ms, checks)) = queue.event_wait.observe() else {
        return;
    };
    let authority = gpu
        .resources
        .event_wait_diagnostic(gpu.space, word)
        .unwrap_or_else(|error| format!("diagnostic_error={error:?}"));
    eprintln!(
        "nvn.event_wait delayed_ms={elapsed_ms} checks={checks} queue_identity={} word={} expected={expected} wrap={wrap} current={current:?} source={source} producer_and_completed={producer:?} {authority}",
        queue.identity,
        word.address(),
    );
}

pub(super) fn advance(
    action: &Action,
    queue: &mut Queue,
    gpu: &mut Gpu<'_>,
    native: &mut Ready,
    origin: Origin,
) -> Result<Option<Block>, BootFault> {
    match action {
        Action::Signal {
            word, add, value, ..
        } => {
            let program = match action.signal_program(gpu.device, gpu.space) {
                Ok(program) => program,
                Err(error) => {
                    flush(queue, gpu, native, "event-signal-error")?;
                    if let Some(tail) = &queue.tail
                        && !tail.completed().map_err(fault)?
                    {
                        return Ok(Some(Block::Physical(
                            tail.clone(),
                            "event-signal-validation",
                        )));
                    }
                    return Err(error);
                }
            };
            native.push(program);
            // Only prepare an ADD early if another queue actually needs this
            // word. Borrow the result of the original ordered atomic from the
            // pending alias overlay; never read or apply ADD on the CPU here.
            let nominated = gpu.event_demands.needs_signal(
                queue.identity,
                word,
                if *add { None } else { Some(*value) },
            );
            let result = if !*add {
                Some(*value)
            } else if nominated && native.prepare(gpu)? {
                native
                    .preparation
                    .pending_event_value(word.physical_address())
            } else {
                None
            };
            if prefix_trace::issue(queue.identity) {
                native.mark_event(origin.edge(
                    word,
                    *value,
                    if *add { "add" } else { "set" },
                    None,
                    result,
                    None,
                ));
            }
            if nominated && (!*add || gpu.event_demands.needs_signal(queue.identity, word, result))
            {
                // Unknown ADD is a potential release, not a decision. Submit
                // through the actual atomic and let the blocked queue recheck.
                flush(queue, gpu, native, "event-consumer-demand")?;
            } else if native.full() {
                flush(queue, gpu, native, "ready-limit")?;
            }
            platform::frame_trace::event(
                "nvn_event_device_signal",
                format_args!(
                    "word={} queue_identity={} value={value} add={add}",
                    word.address(),
                    queue.identity,
                ),
            );
            Ok(None)
        }
        Action::Wait { word, wrap, value } => {
            if native.wait_only()
                && let Ok(EventValue::Device(current, producer)) =
                    gpu.resources.observe_event(gpu.space, word, true)
                && matches_wait(current, *value, *wrap)
                && native.join_wait(&producer)
            {
                // Both original operands were qualified independently under
                // the SDK owner. With no intervening native work, one leading
                // dependency covers them without an empty physical submission.
                device_wait(
                    queue, native, origin, word, *value, *wrap, current, &producer, true, false,
                    true,
                );
                queue.event_wait.clear();
                return Ok(None);
            }
            if !native.programs.is_empty()
                && gpu
                    .resources
                    .event_producer_hint(word)
                    .is_some_and(|current| matches_wait(current, *value, *wrap))
                && native.prepare(gpu)?
                && !native.preparation.changes_event(word.physical_address())
                && let Ok(EventValue::Device(current, producer)) =
                    gpu.resources.observe_event(gpu.space, word, true)
                && matches_wait(current, *value, *wrap)
            {
                // The pending alias overlay proved this word unchanged. Only
                // commands after this original position acquire the receipt.
                device_wait(
                    queue, native, origin, word, *value, *wrap, current, &producer, true, true,
                    false,
                );
                queue.event_wait.clear();
                native.preparation.wait_before_suffix(producer);
                return Ok(None);
            }
            // A locally written, unknown or unresolved word still needs the
            // actual preceding work to release it before observation.
            flush(queue, gpu, native, "wait-event")?;
            let observed = gpu.resources.observe_event(gpu.space, word, true)?;
            let observed = match observed {
                EventValue::Device(current, producer) => {
                    let ready = matches_wait(current, *value, *wrap);
                    device_wait(
                        queue, native, origin, word, *value, *wrap, current, &producer, ready,
                        false, false,
                    );
                    if ready {
                        queue.event_wait.clear();
                        native.wait_after(producer);
                        return Ok(None);
                    }
                    let completed = producer.completed().map_err(fault)?;
                    blocked(
                        queue,
                        gpu,
                        word,
                        *value,
                        *wrap,
                        Some(current),
                        "device-proof",
                        Some((producer.value(), completed)),
                    );
                    gpu.event_demands
                        .blocked(queue.identity, word, *value, *wrap);
                    return Ok(Some(if completed {
                        Block::GuestWord(word.address())
                    } else {
                        Block::Physical(producer, "event-condition")
                    }));
                }
                EventValue::Pending(producer) => {
                    blocked(
                        queue,
                        gpu,
                        word,
                        *value,
                        *wrap,
                        None,
                        "unknown-add",
                        Some((producer.value(), false)),
                    );
                    gpu.event_demands
                        .blocked(queue.identity, word, *value, *wrap);
                    return Ok(Some(Block::Physical(producer, "event-value")));
                }
                EventValue::Cpu(current) => Some((current, matches_wait(current, *value, *wrap))),
                EventValue::Publish => None,
            };
            if platform::frame_trace::event_enabled("nvn_event") {
                let queue_id = queue.identity;
                let tail = queue.tail.as_ref().map(nvn::Submission::value);
                let ready = observed.map(|(_, ready)| ready);
                platform::frame_trace::event(
                    "nvn_event",
                    format_args!(
                        "word={} signal=false ready={ready:?} queue_identity={queue_id} tail={tail:?} value={value} mode={wrap}",
                        word.address()
                    ),
                );
            }
            if prefix_trace::issue(queue.identity) {
                let status = match observed {
                    Some((_, true)) => "canonical-ready",
                    Some((_, false)) => "canonical-blocked",
                    None => "canonical-publication",
                };
                origin
                    .edge(
                        word,
                        *value,
                        "wait",
                        None,
                        observed.map(|(v, _)| v),
                        Some(*wrap),
                    )
                    .report("event-check", queue.identity, None, status);
            }
            match observed {
                Some((_, true)) => {
                    queue.event_wait.clear();
                    Ok(None)
                }
                Some((current, false)) => {
                    blocked(
                        queue,
                        gpu,
                        word,
                        *value,
                        *wrap,
                        Some(current),
                        "canonical",
                        None,
                    );
                    gpu.event_demands
                        .blocked(queue.identity, word, *value, *wrap);
                    Ok(Some(Block::GuestWord(word.address())))
                }
                None => {
                    blocked(queue, gpu, word, *value, *wrap, None, "publication", None);
                    gpu.event_demands
                        .blocked(queue.identity, word, *value, *wrap);
                    Ok(Some(Block::Publish(word.address())))
                }
            }
        }
    }
}

fn device_wait(
    queue: &Queue,
    native: &mut Ready,
    origin: Origin,
    word: &EventWord,
    value: u32,
    wrap: bool,
    current: u32,
    producer: &nvn::Submission,
    ready: bool,
    interior: bool,
    joined: bool,
) {
    platform::frame_trace::event(
        "nvn_event_device_wait",
        format_args!(
            "word={} queue_identity={} producer={} current={current} value={value} wrap={wrap} ready={ready} interior={interior} joined={joined}",
            word.address(),
            queue.identity,
            producer.value(),
        ),
    );
    if prefix_trace::issue(queue.identity) {
        let edge = origin.edge(
            word,
            value,
            "wait",
            Some(producer.value()),
            Some(current),
            Some(wrap),
        );
        edge.report(
            "event-check",
            queue.identity,
            None,
            if ready { "ready" } else { "blocked" },
        );
        if ready {
            native.mark_event(edge);
        }
    }
}
