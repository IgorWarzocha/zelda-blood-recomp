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
        // Every actual draw/dispatch interval joins its stage-product events
        // to the operation's GPU sample, including commands below the noise
        // floor. Other phases retain the threshold. This owner exists only in
        // the bounded causal capture; ordinary phase profiling is unchanged.
        let operation = self.scope == "replay-command"
            && (self.phase.starts_with("DRAW") || self.phase.starts_with("DISPATCH"));
        // Preserve real endpoints: nested scopes are not additive CPU busy.
        if operation || end.saturating_sub(self.started) >= 100_000 {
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
