use std::{
    io::{self, Write},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

pub(in crate::frame_trace) struct Focus {
    lead: Option<Duration>,
    narrow: AtomicBool,
}

impl Focus {
    pub(in crate::frame_trace) fn new(
        whole: Option<Duration>,
        on_trigger: bool,
    ) -> Result<Self, String> {
        let texture = super::texture_lineage();
        let lead = match std::env::var_os("ZELDA_FRAME_CAUSAL_TEXTURE_LEAD_SECONDS") {
            None => None,
            Some(value) => {
                let seconds = value.to_str().and_then(|value| value.parse::<u64>().ok());
                let duration = seconds
                    .filter(|&seconds| seconds > 0)
                    .map(Duration::from_secs);
                let Some(duration) = duration.filter(|&lead| {
                    on_trigger && !texture && whole.is_some_and(|whole| lead < whole)
                }) else {
                    return Err("texture lead requires whole-on-trigger, no fixed texture lineage, and a shorter positive duration than the whole capture".into());
                };
                Some(duration)
            }
        };
        Ok(Self {
            lead,
            narrow: AtomicBool::new(texture || lead.is_some()),
        })
    }

    pub(in crate::frame_trace) fn lead_seconds(&self) -> u64 {
        self.lead.map_or(0, |duration| duration.as_secs())
    }

    pub(in crate::frame_trace) fn narrow(&self) -> bool {
        self.narrow.load(Ordering::Relaxed)
    }

    pub(in crate::frame_trace) fn event(&self, kind: &str) -> bool {
        let narrow = self.narrow();
        super::event(kind, narrow)
            || (narrow
                && self.lead.is_some()
                && matches!(
                    kind,
                    "nvn_queue_submit"
                        | "nvn_global_access_plan"
                        | "nvn_prefix_edge"
                        | "nvn_source_analysis_flight"
                ))
    }

    pub(in crate::frame_trace) fn span(&self, kind: &str) -> bool {
        super::span(kind, self.narrow())
    }

    pub(in crate::frame_trace) fn widen(
        &self,
        start: Instant,
        file: &mut impl Write,
    ) -> io::Result<()> {
        if self.narrow() && self.lead.is_some_and(|lead| start.elapsed() >= lead) {
            let before = super::super::now_ns();
            self.narrow.store(false, Ordering::Release);
            let after = super::super::now_ns();
            writeln!(
                file,
                "# capture_focus full_open_before_ns={before} full_from_ns={after} missing_edges=preexisting_jobs_before_focus"
            )?;
        }
        Ok(())
    }
}
