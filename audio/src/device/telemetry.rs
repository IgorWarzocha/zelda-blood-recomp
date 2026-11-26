//! Optional playback statistics, written under the existing ring lock.

#[derive(Default)]
pub(super) struct OutputStats {
    pub(super) produced: u64,
    pub(super) requested: u64,
    pub(super) delivered: u64,
    pub(super) prefill_missing: u64,
    pub(super) underruns: u64,
    pub(super) missing: u64,
    pub(super) skipped: u64,
    pub(super) rejected: u64,
    pub(super) nonzero: u64,
    overunity: u64,
    nonfinite: u64,
    peak: f32,
}

impl OutputStats {
    pub(super) fn observe(&mut self, interleaved: &[f32]) {
        for &sample in interleaved {
            if !sample.is_finite() {
                self.nonfinite += 1;
            } else {
                self.peak = self.peak.max(sample.abs());
                self.overunity += u64::from(sample.abs() > 1.0);
            }
        }
    }

    pub(super) fn report(&self, elapsed_ns: u64, queued: u64, gap_ns: u64) {
        let seconds = elapsed_ns as f64 / 1e9;
        eprintln!(
            "audio: output interval={seconds:.3}s produced_hz={:.0} requested_hz={:.0} delivered_hz={:.0} queued={queued} callback_gap_max_ms={:.2} underruns={} missing={} prefill_silence={} skipped={} rejected={} nonzero={} peak={:.3} overunity_samples={} nonfinite_samples={}",
            self.produced as f64 / seconds,
            self.requested as f64 / seconds,
            self.delivered as f64 / seconds,
            gap_ns as f64 / 1e6,
            self.underruns,
            self.missing,
            self.prefill_missing,
            self.skipped,
            self.rejected,
            self.nonzero,
            self.peak,
            self.overunity,
            self.nonfinite,
        );
    }
}
