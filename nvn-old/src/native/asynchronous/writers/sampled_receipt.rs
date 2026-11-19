//! New writers and CPU admissions expire table reuse before granting access.
use super::*;
use crate::native::DeviceSession;
use crate::native::source_receipt::Receipt;

impl DeviceSession {
    pub(in crate::native) fn subscribe_image_writer_domains(
        &self,
        spans: &[Span],
        receipt: &Receipt,
    ) -> Result<bool, Error> {
        let mut writers = self.shared.sync.writers.lock()?;
        writers.healthy()?;
        if writers.counter_index.predecessor(spans, None).is_some() {
            return Ok(false);
        }
        for &span in spans {
            if let Some(start) = span.cpu_address {
                let range = (start, start.checked_add(span.size).ok_or(Error::Argument)?);
                if writers
                    .accesses
                    .values()
                    .any(|access| access.ranges.iter().any(|&cpu| overlaps(cpu, range)))
                {
                    return Ok(false);
                }
            }
            writers.image_readers.subscribe(span, receipt);
        }
        Ok(true)
    }
}
