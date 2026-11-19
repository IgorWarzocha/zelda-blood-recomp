//! A texture owns its backing geometry, never a cached permission or content verdict.
use super::{Error, Texture};
use crate::native::DeviceSession;
use crate::native::virtual_pool::Span;
use std::sync::{Arc, RwLock};
#[derive(Default)]
pub(super) struct Mapping(RwLock<Option<(crate::native::source_receipt::Receipt, Arc<[Span]>)>>);
impl Texture {
    pub(in crate::native) fn spans(
        &self,
        runtime: &DeviceSession,
        size: u64,
    ) -> Result<Arc<[Span]>, Error> {
        if size != self.layout.size {
            return Ok(runtime.gpu_spans(self.storage, size)?.into());
        }
        if let Some((witness, spans)) = &*self.mapping.0.read().map_err(|_| Error::Argument)?
            && !runtime.shared.virtual_pools.is_poisoned()
            && witness.current()
        {
            return Ok(spans.clone());
        }
        let (witness, spans) = {
            let pools = runtime.pool_catalog()?;
            let spans: Arc<[Span]> = pools
                .spans(self.storage, size)
                .map_err(|e| {
                    e.context(format!(
                        "resolve texture GPU range {:#x}+{size:#x}",
                        self.storage
                    ))
                })?
                .into();
            (pools.mapping_receipt(), spans)
        };
        let mut mapping = self.mapping.0.write().map_err(|_| Error::Argument)?;
        if witness.current() {
            *mapping = Some((witness, spans.clone()));
        }
        Ok(spans)
    }
}
