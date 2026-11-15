//! Phase attribution inside the existing bounded causal window, not another log.
pub(super) struct Phase {
    scope: &'static str,
    phase: &'static str,
    started: u64,
}

impl Phase {
    pub(super) fn begin(scope: &'static str, phase: &'static str) -> Option<Self> {
        platform::frame_trace::active().then(|| Self {
            scope,
            phase,
            started: platform::frame_trace::now_ns(),
        })
    }

    pub(super) fn advance(&mut self, phase: &'static str, resource: Option<(u64, u64)>) {
        let end = platform::frame_trace::now_ns();
        // Short phases stay below the trace's noise floor. Report real elapsed
        // endpoints so nested scopes can be unioned, never added as CPU busy.
        if end.saturating_sub(self.started) >= 100_000 {
            platform::frame_trace::tail(
                "replay_phase",
                format_args!(
                    "scope={} phase={} begin_ns={} end_ns={end} resource={resource:?}",
                    self.scope, self.phase, self.started
                ),
            );
        }
        self.started = end;
        self.phase = phase;
    }
}
