//! Recorded event signals stay on the native queue. A current known producer
//! can satisfy a GPU wait through its real retained receipt; CPU observers and
//! unproved/external conditions keep canonical publication and the original wait.
use super::super::events::{Action, matches_wait};
use super::*;
use crate::graphics::guest_memory::{EventValue, EventWord};
use std::time::{Duration, Instant};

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
            native.note_queue(queue.address);
            native.push(program);
            native.has_event_signal = true;
            gpu.event_demands
                .record_device_signal(word.physical_address());
            // Check whether another blocked queue can now observe this signal
            // inside the SAME unified DeviceBatch without flushing. Only an
            // unknown ADD result requires submitting to the GPU first.
            let nominated = gpu.event_demands.needs_signal(
                queue.identity,
                word,
                if *add { None } else { Some(*value) },
            );
            if nominated {
                if !*add {
                    gpu.woke_event_consumer = true;
                } else if native.prepare(gpu)? {
                    let result = native
                        .preparation
                        .pending_event_value(word.physical_address());
                    if result.is_some() {
                        if gpu.event_demands.needs_signal(queue.identity, word, result) {
                            gpu.woke_event_consumer = true;
                        }
                    } else {
                        flush(queue, gpu, native, "event-consumer-demand")?;
                        gpu.woke_event_consumer = true;
                    }
                } else {
                    flush(queue, gpu, native, "guarded-image-import")?;
                    gpu.woke_event_consumer = true;
                }
            }
            if native.full() {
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
            word.check_live()?;
            if native.wait_only() {
                match gpu.resources.observe_event(gpu.space, word, true)? {
                    EventValue::Cpu(current) if matches_wait(current, *value, *wrap) => {
                        trace_cpu_event(queue, word, *value, *wrap, Some(true));
                        queue.event_wait.clear();
                        return Ok(None);
                    }
                    EventValue::Device(current, producer)
                        if matches_wait(current, *value, *wrap) && native.join_wait(&producer) =>
                    {
                        device_wait(
                            queue, word, *value, *wrap, current, &producer, true, false, true,
                        );
                        queue.event_wait.clear();
                        return Ok(None);
                    }
                    _ => {}
                }
            }
            if !native.programs.is_empty() {
                let untouched = native.preparation.is_empty()
                    && !native.prefix.may_touch_event(
                        gpu.resources,
                        word,
                        queue.tail.as_ref().map(nvn::Submission::value),
                        &native.programs,
                    );
                if untouched {
                    // No program in this DeviceBatch touches `word`: observe
                    // without opening AliasPrefix (avoiding forced batch-prepared
                    // micro-submits when parking on an unrelated event).
                    match gpu.resources.observe_event(gpu.space, word, true)? {
                        EventValue::Cpu(current) if matches_wait(current, *value, *wrap) => {
                            trace_cpu_event(queue, word, *value, *wrap, Some(true));
                            queue.event_wait.clear();
                            return Ok(None);
                        }
                        EventValue::Device(current, producer)
                            if matches_wait(current, *value, *wrap) =>
                        {
                            if !native.prepare(gpu)? {
                                flush(queue, gpu, native, "guarded-image-import")?;
                            } else {
                                device_wait(
                                    queue, word, *value, *wrap, current, &producer, true, true,
                                    false,
                                );
                                queue.event_wait.clear();
                                native.preparation.wait_before_suffix(producer);
                                return Ok(None);
                            }
                        }
                        EventValue::Device(current, producer) => {
                            gpu.event_demands
                                .record_device_signal(word.physical_address());
                            blocked(
                                queue,
                                gpu,
                                word,
                                *value,
                                *wrap,
                                Some(current),
                                "device-proof",
                                Some((producer.value(), producer.is_known_complete())),
                            );
                            gpu.event_demands
                                .blocked(queue.identity, word, *value, *wrap);
                            return Ok(Some(Block::DeviceEvent(word.address())));
                        }
                        EventValue::Pending(producer) => {
                            gpu.event_demands
                                .record_device_signal(word.physical_address());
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
                        EventValue::Cpu(current) => {
                            trace_cpu_event(queue, word, *value, *wrap, Some(false));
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
                            return Ok(Some(
                                if gpu
                                    .event_demands
                                    .is_device_signaled(word.physical_address())
                                {
                                    Block::DeviceEvent(word.address())
                                } else {
                                    Block::GuestWord(word.address())
                                },
                            ));
                        }
                        EventValue::Publish => {
                            trace_cpu_event(queue, word, *value, *wrap, None);
                            blocked(queue, gpu, word, *value, *wrap, None, "publication", None);
                            gpu.event_demands
                                .blocked(queue.identity, word, *value, *wrap);
                            return Ok(Some(Block::Publish(word.address())));
                        }
                    }
                } else if !native.prepare(gpu)? {
                    flush(queue, gpu, native, "guarded-image-import")?;
                } else if native.preparation.changes_event(word.physical_address()) {
                    if let Some(current) = native
                        .preparation
                        .pending_event_value(word.physical_address())
                    {
                        if matches_wait(current, *value, *wrap) {
                            // A predecessor in this same DeviceBatch already
                            // signaled a matching value; FIFO order guarantees
                            // visibility without flushing or semaphore waits.
                            platform::frame_trace::event(
                                "nvn_event_device_wait",
                                format_args!(
                                    "word={} queue_identity={} producer=0 current={current} value={value} wrap={wrap} ready=true interior=true joined=false in_batch=true",
                                    word.address(),
                                    queue.identity,
                                ),
                            );
                            queue.event_wait.clear();
                            return Ok(None);
                        }
                        // Pending value in DeviceBatch has not reached expected
                        // yet; yield to other queues in the same sweep without
                        // flushing DeviceBatch prematurely.
                        gpu.event_demands
                            .blocked(queue.identity, word, *value, *wrap);
                        return Ok(Some(Block::DeviceEvent(word.address())));
                    }
                    // Unknown ADD or non-event raw write in this batch must
                    // execute on GPU before observation.
                    flush(queue, gpu, native, "wait-event")?;
                } else {
                    // Word is unchanged by this DeviceBatch: observe both
                    // Device and Cpu values without flushing.
                    match gpu.resources.observe_event(gpu.space, word, true)? {
                        EventValue::Cpu(current) if matches_wait(current, *value, *wrap) => {
                            trace_cpu_event(queue, word, *value, *wrap, Some(true));
                            queue.event_wait.clear();
                            return Ok(None);
                        }
                        EventValue::Device(current, producer)
                            if matches_wait(current, *value, *wrap) =>
                        {
                            device_wait(
                                queue, word, *value, *wrap, current, &producer, true, true, false,
                            );
                            queue.event_wait.clear();
                            native.preparation.wait_before_suffix(producer);
                            return Ok(None);
                        }
                        EventValue::Device(current, producer) => {
                            // `producer` already has proved value `current != expected`
                            // and can never satisfy this wait upon retirement. Park on
                            // event-driven `Block::DeviceEvent` instead of GPU-parking
                            // on the in-flight batch.
                            gpu.event_demands
                                .record_device_signal(word.physical_address());
                            blocked(
                                queue,
                                gpu,
                                word,
                                *value,
                                *wrap,
                                Some(current),
                                "device-proof",
                                Some((producer.value(), producer.is_known_complete())),
                            );
                            gpu.event_demands
                                .blocked(queue.identity, word, *value, *wrap);
                            return Ok(Some(Block::DeviceEvent(word.address())));
                        }
                        EventValue::Pending(producer) => {
                            gpu.event_demands
                                .record_device_signal(word.physical_address());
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
                        EventValue::Cpu(current) => {
                            trace_cpu_event(queue, word, *value, *wrap, Some(false));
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
                            return Ok(Some(
                                if gpu
                                    .event_demands
                                    .is_device_signaled(word.physical_address())
                                {
                                    Block::DeviceEvent(word.address())
                                } else {
                                    Block::GuestWord(word.address())
                                },
                            ));
                        }
                        EventValue::Publish => {
                            trace_cpu_event(queue, word, *value, *wrap, None);
                            blocked(queue, gpu, word, *value, *wrap, None, "publication", None);
                            gpu.event_demands
                                .blocked(queue.identity, word, *value, *wrap);
                            return Ok(Some(Block::Publish(word.address())));
                        }
                    }
                }
            }
            if native.wait_only() {
                flush(queue, gpu, native, "wait-event")?;
            }
            let observed = gpu.resources.observe_event(gpu.space, word, true)?;
            let observed = match observed {
                EventValue::Device(current, producer) => {
                    let ready = matches_wait(current, *value, *wrap);
                    device_wait(
                        queue, word, *value, *wrap, current, &producer, ready, false, false,
                    );
                    if ready {
                        queue.event_wait.clear();
                        native.note_queue(queue.address);
                        native.wait_after(producer);
                        return Ok(None);
                    }
                    // `producer` already has proved value `current != expected`
                    // and can never satisfy this wait upon retirement. Wait for
                    // the next signal via `Block::DeviceEvent` without GPU-parking.
                    gpu.event_demands
                        .record_device_signal(word.physical_address());
                    blocked(
                        queue,
                        gpu,
                        word,
                        *value,
                        *wrap,
                        Some(current),
                        "device-proof",
                        Some((producer.value(), producer.is_known_complete())),
                    );
                    gpu.event_demands
                        .blocked(queue.identity, word, *value, *wrap);
                    return Ok(Some(Block::DeviceEvent(word.address())));
                }
                EventValue::Pending(producer) => {
                    gpu.event_demands
                        .record_device_signal(word.physical_address());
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
            trace_cpu_event(queue, word, *value, *wrap, observed.map(|(_, ready)| ready));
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
                    Ok(Some(
                        if gpu
                            .event_demands
                            .is_device_signaled(word.physical_address())
                        {
                            Block::DeviceEvent(word.address())
                        } else {
                            Block::GuestWord(word.address())
                        },
                    ))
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

fn trace_cpu_event(queue: &Queue, word: &EventWord, value: u32, wrap: bool, ready: Option<bool>) {
    if platform::frame_trace::event_enabled("nvn_event") {
        let queue_id = queue.identity;
        let tail = queue.tail.as_ref().map(nvn::Submission::value);
        platform::frame_trace::event(
            "nvn_event",
            format_args!(
                "word={} signal=false ready={ready:?} queue_identity={queue_id} tail={tail:?} value={value} mode={wrap}",
                word.address()
            ),
        );
    }
}

fn device_wait(
    queue: &Queue,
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
}
