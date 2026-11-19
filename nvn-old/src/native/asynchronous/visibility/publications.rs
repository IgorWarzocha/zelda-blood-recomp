//! Pending CPU effects are address-specific, unlike a submission backlog.
use super::*;

impl Runtime {
    pub(in crate::native::asynchronous) fn record_submitted_cpu_publications(
        &self,
        epoch: ReplayEpoch,
        publications: &[crate::native::replay::canonical::Publication],
        counters: &[crate::native::replay::counter::Submitted],
        events: &[crate::record::SignalEvent],
        present_window: Option<u64>,
    ) -> Result<(), Error> {
        let mut ranges = Vec::new();
        let mut spans = Vec::new();
        let mut images = Vec::new();
        for publication in publications {
            spans.extend_from_slice(publication.spans());
            if !publication.is_buffer() {
                images.extend_from_slice(publication.spans());
            }
        }
        for counters in counters {
            for report in &counters.reports {
                for span in self.gpu_spans(report.address, 16)? {
                    if let Some(base) = span.cpu_address {
                        ranges.push((base, base.checked_add(span.size).ok_or(Error::Argument)?));
                    }
                    spans.push(span);
                }
            }
        }
        for signal in events {
            let address = signal.storage.value();
            ranges.push((address, address.checked_add(4).ok_or(Error::Argument)?));
        }
        if let Some(window) = present_window {
            let address = window.checked_add(80).ok_or(Error::Argument)?;
            ranges.push((address, address.checked_add(8).ok_or(Error::Argument)?));
        }
        if spans.is_empty() && ranges.is_empty() {
            return Ok(());
        }
        if !spans.is_empty() {
            self.register_canonical_publications(epoch, &spans, &images)?;
        }
        self.register_cpu_publications(epoch, &ranges)
    }
}
