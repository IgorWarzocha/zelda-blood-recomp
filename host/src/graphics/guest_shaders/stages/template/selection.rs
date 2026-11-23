//! One original recorder stage owns scalar inputs and physical publications.
//! Its material nomination remains weak and grants no descriptor authority.
use super::*;
use crate::graphics::guest_shaders::banks::Bank;

#[derive(Clone, Default)]
pub(in crate::graphics) struct StageSite(Arc<Site>);

#[derive(Default)]
struct Site {
    material: Mutex<Option<Prior>>,
    publication: Mutex<resident::Publication>,
    payloads: Mutex<[Option<crate::graphics::guest_shaders::banks::Payload>; n::CBUF_COUNT]>,
}

struct Prior {
    product: Weak<materials::Product>,
    scope: Weak<DescriptorScope>,
}

impl StageSite {
    pub(super) fn publication(
        &self,
    ) -> Result<std::sync::MutexGuard<'_, resident::Publication>, BootFault> {
        self.0.publication.lock().map_err(fault)
    }

    /// Input equality is established once at ordered capture. The original
    /// immutable payload owner then reaches every physical consumer directly.
    pub(super) fn canonicalize(&self, banks: &mut Banks) {
        let mut payloads = self.0.payloads.lock().unwrap();
        for (bank, prior) in banks.banks.iter_mut().zip(payloads.iter_mut()) {
            if let Bank::Bytes(bytes) = bank {
                if let Some(old) = prior.as_ref().filter(|old| old.same(bytes)) {
                    *bytes = old.clone();
                } else {
                    *prior = Some(bytes.clone());
                }
            } else {
                *prior = None;
            }
        }
    }

    pub(super) fn lend(
        &self,
        words: &[Option<u32>],
        directories: [u64; 2],
        null_descriptor: bool,
        scope: &Arc<DescriptorScope>,
    ) -> Option<materials::Selected> {
        let owner = self.0.material.lock().unwrap();
        let prior = owner.as_ref()?;
        // The current submission has already admitted this exact descriptor
        // book/mapping. A changed book re-enters exact slot qualification, even
        // when the handle words and directory object IDs happen to be equal.
        let product = prior.product.upgrade()?;
        if !product.witnesses.is_empty() && prior.scope.as_ptr() != Arc::as_ptr(scope) {
            return None;
        }
        let key = &product.cache_key;
        if key.directories != directories
            || key.words != words
            || key.null_descriptor != null_descriptor
        {
            return None;
        }
        Some(materials::Selected::loan(product))
    }

    pub(super) fn remember(&self, selected: &materials::Selected, scope: &Arc<DescriptorScope>) {
        *self.0.material.lock().unwrap() = Some(Prior {
            product: selected.nominate(),
            scope: Arc::downgrade(scope),
        });
    }
}
