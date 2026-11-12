//! Pending CPU effects are address-specific, unlike a submission backlog.
use super::*;

impl Runtime {
    pub(in crate::native::asynchronous) fn record_submitted_cpu_publications(
        &self,
        epoch: ReplayEpoch,
        writes: &[crate::native::replay::pools::BufferWriteback],
        images: &[crate::native::replay::textures::ImageWriteback],
        counters: Option<&crate::native::replay::counter::Submitted>,
        events: &[crate::record::SignalEvent],
        present_window: Option<u64>,
    ) -> Result<(), Error> {
        let mut ranges = Vec::new();
        for write in writes {
            ranges.extend(write.cpu_publication_ranges()?);
        }
        for image in images {
            ranges.extend(image.cpu_publication_ranges(self)?);
        }
        if let Some(counters) = counters {
            for report in &counters.reports {
                for span in self.gpu_spans(report.address, 16)? {
                    if let Some(base) = span.cpu_address {
                        ranges.push((base, base.checked_add(span.size).ok_or(Error::Argument)?));
                    }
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
        self.register_cpu_publications(epoch, &ranges)
    }
}
