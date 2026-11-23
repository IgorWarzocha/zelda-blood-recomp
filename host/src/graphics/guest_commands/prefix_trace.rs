//! Opt-in trace for one producer/consumer queue-incarnation pair.
use platform::frame_trace;
use std::sync::OnceLock;

const EDGE: &str = "nvn_prefix_edge";

fn queues() -> Option<(u32, u32)> {
    static QUEUES: OnceLock<Option<(u32, u32)>> = OnceLock::new();
    *QUEUES.get_or_init(|| {
        let value = std::env::var_os("ZELDA_NVN_PREFIX_QUEUES")?;
        let pair = value.to_str()?.split_once(',')?;
        pair.0.parse().ok().zip(pair.1.parse().ok())
    })
}

pub(in crate::graphics) fn producer(queue: u32) -> bool {
    queues().is_some_and(|(producer, _)| producer == queue)
}

pub(super) fn issue(queue: u32) -> bool {
    queues().is_some_and(|(producer, consumer)| producer == queue || consumer == queue)
        && frame_trace::event_enabled(EDGE)
}

pub(in crate::graphics) fn event(detail: std::fmt::Arguments<'_>) {
    frame_trace::event(EDGE, detail);
}

pub(in crate::graphics) fn active() -> bool {
    frame_trace::event_enabled(EDGE)
}
