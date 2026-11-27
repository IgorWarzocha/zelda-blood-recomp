//! Join slow ordered encoder results to their first accepted physical issue.
use super::{Compiled, Program};
use crate::Submission;
use platform::frame_trace;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock, Weak},
};

const EVENT: &str = "nvn_recording_provenance";
const MIN_WALL_NS: u64 = 5_000_000;
const MAX_RECORDINGS: usize = 128;

#[derive(Default)]
struct Window {
    count: usize,
    pending: HashMap<usize, Mark>,
}

struct Mark {
    // Reserve the allocation identity without keeping sources or Vulkan
    // objects alive. An equal address cannot belong to another incarnation.
    _owner: Weak<Compiled>,
    cut: u64,
    ordinal: usize,
}

fn window() -> &'static Mutex<Window> {
    static WINDOW: OnceLock<Mutex<Window>> = OnceLock::new();
    WINDOW.get_or_init(Mutex::default)
}

#[inline]
fn enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    frame_trace::event_enabled(EVENT)
        && *ENABLED
            .get_or_init(|| std::env::var("ZELDA_NVN_RECORDING_PROVENANCE").as_deref() == Ok("1"))
}

pub(super) fn recorded(program: &Program, cut: u64, ordinal: usize, wall_ns: u64) {
    if wall_ns >= MIN_WALL_NS && enabled() {
        mark(program, cut, ordinal);
    }
}

#[cold]
fn mark(program: &Program, cut: u64, ordinal: usize) {
    let mut window = window().lock().unwrap();
    match window.count {
        MAX_RECORDINGS => {
            window.count += 1;
            drop(window);
            frame_trace::event(
                EVENT,
                format_args!("coverage=recording_cap max_recordings={MAX_RECORDINGS}"),
            );
        }
        count if count < MAX_RECORDINGS => {
            window.count += 1;
            window.pending.insert(
                Arc::as_ptr(&program.0) as usize,
                Mark {
                    _owner: Arc::downgrade(&program.0),
                    cut,
                    ordinal,
                },
            );
        }
        _ => {}
    }
}

#[inline]
pub(crate) fn accepted(receipt: &Submission, programs: &[Program]) {
    if enabled() {
        accepted_selected(receipt, programs);
    }
}

#[cold]
fn accepted_selected(receipt: &Submission, programs: &[Program]) {
    let mut window = window().lock().unwrap();
    if window.pending.is_empty() {
        return;
    }
    let mut matches = Vec::new();
    for (issued_program, program) in programs.iter().enumerate() {
        if let Some(mark) = window.pending.remove(&(Arc::as_ptr(&program.0) as usize)) {
            matches.push((issued_program, program, mark));
        }
    }
    drop(window);
    let timeline = Arc::as_ptr(&receipt.timeline) as usize;
    let value = receipt.value();
    for (issued_program, program, Mark { cut, ordinal, .. }) in matches {
        for (stream, fragment) in program.0.streams().enumerate() {
            let source = fragment.source.identity;
            let source_ops = fragment.source.ops.len();
            frame_trace::event(
                EVENT,
                format_args!(
                    "edge=first_accepted cut={cut} ordinal={ordinal} source={source} source_ops={source_ops} issued_program={issued_program} stream={stream} timeline={timeline:x} value={value} scope=submission_tail"
                ),
            );
        }
    }
}
