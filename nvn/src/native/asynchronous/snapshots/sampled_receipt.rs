//! Exact source versions invalidate readers before another owner can reuse them.
use super::*;
use crate::native::{source_receipt::Receipt, virtual_pool::Span};

impl Runtime {
    pub(in crate::native) fn subscribe_image_source(
        &self,
        span: Span,
        version: u64,
        native: bool,
        packet_scoped: bool,
        receipt: &Receipt,
    ) -> Result<Option<Receipt>, Error> {
        let mut visibility = self
            .asynchronous
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?;
        if visibility.active.is_none() {
            return Ok(None);
        }
        let owners = if native {
            &mut visibility.native_content
        } else {
            &mut visibility.texture_sources
        };
        if !owners.entry(span.serial).or_default().subscribe(
            span.offset,
            span.size,
            version,
            receipt,
        )? {
            return Ok(None);
        }

        // A replica of current device-only bytes has no queued CPU source to
        // reselect at packet adoption. The pool, native version and exact
        // input-copy owners still revoke it across every packet transition.
        let cut = packet_scoped.then(|| {
            visibility
                .image_table_cut
                .get_or_insert_with(Default::default)
                .0
                .clone()
        });
        Ok(Some(cut.unwrap_or_else(|| receipt.clone())))
    }

    pub(in crate::native) fn image_table_sources_healthy(&self) -> Result<(), Error> {
        if self.asynchronous.visibility.is_poisoned()
            || self.memory.is_poisoned()
            || self.virtual_pools.is_poisoned()
        {
            return Err(Error::Argument);
        }
        Ok(())
    }
}
