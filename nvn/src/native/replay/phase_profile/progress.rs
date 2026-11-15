//! Sample facts already observed by real consumers; never inspect extra guest
//! words, poll Vulkan, force completion or hold another owner's mutex.
use super::*;
use crate::{
    native::{ReplayEpoch, provenance::Command},
    record::{SignalEvent, WaitEvent},
};

#[derive(Default)]
pub(super) struct Chronology {
    window: Option<u128>,
    emitted: u32,
    wait: Option<(Option<(u64, u64, usize)>, WaitEvent, u32, bool, u128)>,
    signal: Option<(SignalEvent, ReplayEpoch, Option<u64>, u128)>,
    present: Option<(u64, u64, u64, bool, u128)>,
    present_outcomes: [u64; 2],
}

#[derive(Debug)]
pub(in crate::native) struct Probe {
    pub(in crate::native) sample: u32,
    pub(in crate::native) elapsed_ms: u128,
    pub(in crate::native) wall_ns: u128,
    last_observed_wait: Option<(Option<(u64, u64, usize)>, WaitEvent, u32, bool, u128)>,
    last_released_signal: Option<(SignalEvent, ReplayEpoch, Option<u64>, u128)>,
    last_present_outcome: Option<(u64, u64, u64, bool, u128)>,
    present_outcomes: [u64; 2],
}

impl Probe {
    pub(in crate::native) fn observations(&self) -> String {
        format!(
            "last_wait=[(queue,submit,cursor),wait,current,ready,elapsed_ms]:{:?} last_released_signal=[signal,canonical_epoch,source_ticket,elapsed_ms]:{:?} last_present=[window,guest_frame,texture,displayed,elapsed_ms]:{:?} present_outcomes=[not_displayed,displayed]:{:?}",
            self.last_observed_wait,
            self.last_released_signal,
            self.last_present_outcome,
            self.present_outcomes
        )
    }
}

fn observe(update: impl FnOnce(&mut Chronology, u128)) {
    if let Some(capture) = CAPTURE.get().filter(|c| c.active())
        && let Ok(mut chronology) = capture.chronology.try_lock()
    {
        if let Some(elapsed) = capture.elapsed() {
            update(&mut chronology, elapsed.as_millis());
        }
    }
}

pub(in crate::native) fn observe_wait(
    command: Option<Command>,
    wait: WaitEvent,
    current: u32,
    ready: bool,
) {
    observe(|state, ms| {
        state.wait = Some((
            command.map(|c| (c.queue, c.submission, c.cursor)),
            wait,
            current,
            ready,
            ms,
        ))
    });
}
pub(in crate::native) fn observe_signal(
    signal: SignalEvent,
    epoch: ReplayEpoch,
    ticket: Option<u64>,
) {
    observe(|state, ms| state.signal = Some((signal, epoch, ticket, ms)));
}
pub(in crate::native) fn observe_present(
    window: u64,
    frame: u64,
    serial: u64,
    displayed: bool,
    ticket: Option<u64>,
) {
    platform::frame_trace::guest_presented(window, frame, serial, displayed, ticket);
    if displayed && let Some(capture) = CAPTURE.get() {
        let origin = *capture.first_present.get_or_init(Instant::now);
        vk::anchor_gpu_operation_profile(origin);
    }
    observe(|state, ms| {
        state.present = Some((window, frame, serial, displayed, ms));
        let count = &mut state.present_outcomes[usize::from(displayed)];
        *count = count.saturating_add(1);
    });
}

pub(in crate::native) fn snapshot_due() -> Option<Probe> {
    let capture = CAPTURE.get().filter(|c| c.active())?;
    let mut state = capture.chronology.try_lock().ok()?;
    if state.emitted >= LIMIT {
        return None;
    }
    let elapsed_ms = capture.elapsed()?.as_millis();
    let window = (elapsed_ms - capture.after.as_millis()) / WINDOW_MS;
    if state.window == Some(window) {
        return None;
    }
    state.window = Some(window);
    state.emitted += 1;
    Some(Probe {
        sample: state.emitted,
        elapsed_ms,
        wall_ns: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos(),
        last_observed_wait: state.wait,
        last_released_signal: state.signal,
        last_present_outcome: state.present,
        present_outcomes: state.present_outcomes,
    })
}
