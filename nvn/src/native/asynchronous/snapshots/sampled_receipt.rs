//! Tables share the actual packet lifetime and exact mutable source owners.
use super::*;
use crate::native::{source_receipt::Receipt, virtual_pool::Span};

impl Runtime {
    pub(in crate::native) fn image_table_source_receipt(
        &self,
        sources: &[(Span, u64, bool)],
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
        for &(span, version, native) in sources {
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
                receipt.invalidate();
                return Ok(None);
            }
        }
        Ok(Some(
            visibility
                .image_table_cut
                .get_or_insert_with(Default::default)
                .0
                .clone(),
        ))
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
