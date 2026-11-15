//! Guest playback lifetime, separate from decoder allocation and picture arrival.

use player::MovieState;
use std::sync::atomic::{AtomicU64, Ordering};

pub(super) struct Movie {
    source: u64,
    retained_eos: Vec<u32>,
    phase: Option<MovieState>,
    announced: bool,
    draining: bool,
}

impl Movie {
    pub(super) fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let source = NEXT
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .expect("movie incarnation exhausted");
        Self {
            source,
            retained_eos: Vec::new(),
            phase: None,
            announced: false,
            draining: false,
        }
    }

    pub(super) fn source(&self) -> u64 {
        self.source
    }

    pub(super) fn transition(&mut self, phase: MovieState) {
        if self.phase == Some(phase) {
            return;
        }
        self.phase = Some(phase);
        eprintln!(
            "video: movie lifecycle source={} state={phase:?}",
            self.source
        );
        // An allocated but never-started decoder must not hide another movie.
        if matches!(phase, MovieState::Active | MovieState::Draining) {
            self.announced = true;
        }
        if self.announced {
            player::movie_state(self.source, phase);
        }
    }

    pub(super) fn start(&mut self) {
        self.transition(if self.draining {
            MovieState::Draining
        } else {
            MovieState::Active
        });
    }

    pub(super) fn submitted(&mut self, end: bool) {
        self.draining |= end;
        self.start();
    }

    pub(super) fn reset(&mut self, retained_eos: Vec<u32>) {
        self.transition(MovieState::Stopped);
        *self = Self::new();
        self.retained_eos = retained_eos;
    }

    pub(super) fn released(&mut self, sequence: u32, terminal: bool) {
        // Input EOS is not completion: retain active/draining status until
        // the guest releases the real terminal output or stops/closes playback.
        // Flush preserves completed outputs, including old terminal pictures.
        // Their later release cannot end the next stream using this decoder.
        if terminal && self.draining && !self.retained_eos.contains(&sequence) {
            self.draining = false;
            self.transition(MovieState::Ended);
        }
    }
}
