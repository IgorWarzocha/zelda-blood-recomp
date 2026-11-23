//! Opt-in trace for one producer/consumer queue-incarnation pair.
use platform::frame_trace;
use std::{cell::Cell, sync::OnceLock};

const EDGE: &str = "nvn_prefix_edge";

fn queues() -> Option<(u32, u32)> {
    static QUEUES: OnceLock<Option<(u32, u32)>> = OnceLock::new();
    *QUEUES.get_or_init(|| {
        let value = std::env::var_os("ZELDA_NVN_PREFIX_QUEUES")?;
        let pair = value.to_str()?.split_once(',')?;
        pair.0.parse().ok().zip(pair.1.parse().ok())
    })
}

pub(in crate::graphics) fn tracks(queue: u32) -> bool {
    queues().is_some_and(|(producer, consumer)| queue == producer || queue == consumer)
}

pub(super) fn issue(queue: u32) -> bool {
    tracks(queue) && active()
}

pub(in crate::graphics) fn event(detail: std::fmt::Arguments<'_>) {
    frame_trace::event(EDGE, detail);
}

pub(in crate::graphics) fn active() -> bool {
    frame_trace::event_enabled(EDGE)
}

#[derive(Clone, Copy)]
struct Position {
    queue: u32,
    reservation: usize,
}

thread_local! {
    static REALIZING: Cell<Option<Position>> = const { Cell::new(None) };
}

pub(super) fn realizing<T>(queue: u32, reservation: usize, run: impl FnOnce() -> T) -> T {
    if !issue(queue) {
        return run();
    }
    struct Restore(Option<Position>);
    impl Drop for Restore {
        fn drop(&mut self) {
            REALIZING.set(self.0);
        }
    }
    let _restore = Restore(REALIZING.replace(Some(Position { queue, reservation })));
    run()
}

/// Diagnose a blocked ordered owner without emitting records for ordinary
/// sub-millisecond operations or changing which operands it observes.
pub(in crate::graphics) struct CaptureTiming {
    position: Option<Position>,
    source: [u8; 32],
    last_ns: u64,
}

impl CaptureTiming {
    pub(in crate::graphics) fn new(source: [u8; 32]) -> Self {
        let position = REALIZING.get();
        let last_ns = position.map_or(0, |_| frame_trace::now_ns());
        Self {
            position,
            source,
            last_ns,
        }
    }

    pub(in crate::graphics) fn at(queue: u32, reservation: usize, source: [u8; 32]) -> Self {
        let position = issue(queue).then_some(Position { queue, reservation });
        Self {
            position,
            source,
            last_ns: position.map_or(0, |_| frame_trace::now_ns()),
        }
    }

    pub(in crate::graphics) fn mark(&mut self, phase: &'static str) {
        let Some(Position { queue, reservation }) = self.position else {
            return;
        };
        let end_ns = frame_trace::now_ns();
        let start_ns = std::mem::replace(&mut self.last_ns, end_ns);
        if end_ns.saturating_sub(start_ns) >= 1_000_000 {
            let source = self.source;
            event(format_args!(
                "edge=capture-phase queue_identity={queue} reservation={reservation} phase={phase} start_ns={start_ns} end_ns={end_ns} source={source:02x?}"
            ));
        }
    }
}
