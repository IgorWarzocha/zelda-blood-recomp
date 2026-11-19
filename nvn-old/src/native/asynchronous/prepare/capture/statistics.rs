//! Bounded diagnostics for the submission's actual critical producer.
use super::snapshots::Packet;
use std::{
    sync::atomic::{AtomicUsize, Ordering::Relaxed},
    time::Instant,
};

const LIMIT: usize = 128;
static SLOW_PACKETS: AtomicUsize = AtomicUsize::new(0);

struct Mark {
    wall: Instant,
    cpu: Option<u64>,
}

impl Mark {
    fn now() -> Self {
        Self {
            wall: Instant::now(),
            cpu: platform::frame_trace::thread_cpu_ns(),
        }
    }
}

pub(super) struct Capture {
    start: Option<Mark>,
    phases: [Option<Mark>; 4],
}

impl Capture {
    pub(super) fn begin() -> Self {
        Self {
            start: (platform::frame_trace::active() && SLOW_PACKETS.load(Relaxed) < LIMIT)
                .then(Mark::now),
            phases: [const { None }; 4],
        }
    }

    pub(super) fn mark(&mut self, phase: usize) {
        if self.start.is_some() {
            self.phases[phase] = Some(Mark::now());
        }
    }

    pub(super) fn report(
        self,
        preparation: u64,
        packet: &Packet,
        input_reads: u64,
        closure_reads: u64,
    ) {
        let (Some(start), [Some(inputs), Some(capture), Some(closure), Some(checkpoint)]) =
            (self.start, self.phases)
        else {
            return;
        };
        if checkpoint.wall.duration_since(start.wall).as_millis() < 20
            || SLOW_PACKETS.fetch_add(1, Relaxed) >= LIMIT
        {
            return;
        }
        let interval = |from: &Mark, to: &Mark| {
            (
                to.wall.duration_since(from.wall).as_micros(),
                from.cpu
                    .zip(to.cpu)
                    .and_then(|(from, to)| to.checked_sub(from))
                    .map(|ns| ns / 1000),
            )
        };
        eprintln!(
            "nvn.packet_capture preparation={preparation} logical_bytes={} input_fresh_bytes={input_reads} closure_fresh_bytes={closure_reads} phase_us_wall_cpu inputs={:?} capture={:?} closure_and_roots={:?} checkpoint={:?}; checkpoint history is separate from immediate CPU snapshot bytes",
            packet.len(),
            interval(&start, &inputs),
            interval(&inputs, &capture),
            interval(&capture, &closure),
            interval(&closure, &checkpoint),
        );
    }
}
