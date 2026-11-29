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

const PRODUCT_LRU: usize = 16;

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
pub(super) struct Products(Mutex<[Option<Current>; PRODUCT_LRU]>);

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
        let mut slots = self
            .0
            .products
            .0
            .lock()
            .map_err(|_| Error::Invalid("material binding publication poisoned"))?;
        for i in 0..PRODUCT_LRU {
            if let Some(prior) = slots[i].as_mut()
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
                    let native = prior.entry.native.clone();
                    if i != 0 {
                        slots[..=i].rotate_right(1);
                    }
                    return Ok(Some(native));
                }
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
        // Drop dead context entries first so their retained budget is returned.
        for slot in slots.iter_mut() {
            if slot
                .as_ref()
                .is_some_and(|c| c.entry.context.strong_count() == 0)
            {
                slot.take();
            }
        }
        // Retain up to 4 recent layout products in LRU order so multi-layout
        // materials do not thrash. Existing composed snapshots own their
        // successful product independently.
        let victim = slots
            .iter()
            .position(Option::is_none)
            .unwrap_or(PRODUCT_LRU - 1);
        slots[victim].take();
        if native.retain(bytes) {
            slots[..=victim].rotate_right(1);
            slots[0] = Some(Current {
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
