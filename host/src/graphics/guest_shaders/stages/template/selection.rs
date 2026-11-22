//! The recorder's procedure can lend its last qualified material without
//! re-entering the recipe index. It owns no catalogue, scope or GPU allocation.
use super::*;

#[derive(Default)]
pub(in crate::graphics) struct StageSite(Mutex<Option<Prior>>);

struct Prior {
    product: Weak<materials::Product>,
    scope: Weak<DescriptorScope>,
}

impl StageSite {
    pub(super) fn lend(
        &self,
        words: &[Option<u32>],
        directories: [u64; 2],
        null_descriptor: bool,
        scope: &Arc<DescriptorScope>,
    ) -> Option<materials::Selected> {
        let owner = self.0.lock().unwrap();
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
        *self.0.lock().unwrap() = Some(Prior {
            product: selected.nominate(),
            scope: Arc::downgrade(scope),
        });
    }
}
