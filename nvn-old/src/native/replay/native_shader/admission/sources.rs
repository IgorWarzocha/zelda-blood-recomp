//! Reuse complete CPU observations at their existing mutation owner.
use super::*;
use crate::native::DeviceSession;
pub(super) use crate::native::asynchronous::SourceReceipt;

#[derive(Default)]
pub(super) struct Sources {
    queries: u64,
    retained: u64,
}

impl Sources {
    pub(super) fn revision(
        &mut self,
        runtime: &DeviceSession,
        span: Span,
        receipt: &mut Option<SourceReceipt>,
    ) -> Result<Option<Revision>, Error> {
        self.queries += 1;
        let current = receipt
            .as_ref()
            .map(|receipt| receipt.current(runtime))
            .transpose()?
            .flatten();
        let revision = match current {
            Some(revision) => {
                self.retained += 1;
                Some(revision)
            }
            None => {
                // Only an already retained admission asks for a receipt. Cold
                // one-use inputs keep the scalar observation and allocate none.
                *receipt = runtime.queued_input_source_receipt(span)?;
                receipt.as_ref().map(SourceReceipt::observed)
            }
        };
        if self.queries.is_power_of_two() {
            eprintln!(
                "nvn: retained CPU source observations queries={} unchanged={} refreshed={}; exact range mutation and active-packet owners, visibility loans avoided on unchanged observations; current dependencies, mapping, copy protection and fault tickets retained",
                self.queries,
                self.retained,
                self.queries - self.retained,
            );
        }
        Ok(revision)
    }
}
