//! Original immutable material products replace per-combination row preparation.
//! A product holds descriptor/table storage only; its material owns real targets.
use super::*;
use crate::{
    BindingLayout,
    context::Context,
    descriptor::{HeapPlan, layout::Qualified},
};
use native_vk::graphics::GraphicsHeapBindingProduct;
use std::{
    mem::{size_of, size_of_val},
    sync::Weak,
};

struct Entry {
    context: Weak<Context>,
    bindings: Box<[BindingLayout]>,
    native: GraphicsHeapBindingProduct,
}
struct Current {
    entry: Arc<Entry>,
    live: Weak<Qualified>,
}
#[derive(Default)]
pub(super) struct Products(Mutex<Option<Current>>);

impl DescriptorMaterial {
    pub(in crate::descriptor) fn binding_ids(&self) -> &[u32] {
        &self.0.binding_ids
    }

    pub(in crate::descriptor) fn binding_product(
        &self,
        ctx: &Arc<Context>,
        plan: &HeapPlan,
        schema: &BTreeMap<u32, BindingLayout>,
        live: &Arc<Qualified>,
    ) -> Result<Option<GraphicsHeapBindingProduct>, Error> {
        let mut current = self
            .0
            .products
            .0
            .lock()
            .map_err(|_| Error::Invalid("material binding publication poisoned"))?;
        if let Some(prior) = current.as_mut()
            && prior
                .entry
                .context
                .upgrade()
                .is_some_and(|owner| Arc::ptr_eq(&owner, ctx))
        {
            let same = prior
                .live
                .upgrade()
                .is_some_and(|old| Arc::ptr_eq(&old, live));
            if same
                || prior
                    .entry
                    .bindings
                    .iter()
                    .all(|binding| live.bindings.get(&binding.binding) == Some(binding))
            {
                if !same {
                    prior.live = Arc::downgrade(live);
                }
                return Ok(Some(prior.entry.native.clone()));
            }
        }
        // Membership belongs to construction, including currently empty sparse
        // bindings. No descriptor row is rediscovered merely to build this key.
        let bindings = self
            .0
            .binding_ids
            .iter()
            .map(|binding| {
                live.bindings
                    .get(binding)
                    .copied()
                    .ok_or(Error::Invalid("heap material has absent live binding"))
            })
            .collect::<Result<Box<[_]>, _>>()?;
        let Some(native) = plan.product(ctx, schema, self, live, &bindings)? else {
            return Ok(None);
        };
        let bytes = size_of::<Entry>() + 2 * size_of::<usize>() + size_of_val(bindings.as_ref());
        // Retain one current product, not a history of changing operands.
        // Existing composed snapshots own their successful product independently.
        current.take();
        if native.retain(bytes) {
            *current = Some(Current {
                live: Arc::downgrade(live),
                entry: Arc::new(Entry {
                    context: Arc::downgrade(ctx),
                    bindings,
                    native: native.clone(),
                }),
            });
        }
        Ok(Some(native))
    }
}
