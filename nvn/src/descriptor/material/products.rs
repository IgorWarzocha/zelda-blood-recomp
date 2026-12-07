//! Original immutable material products replace per-combination row preparation.
//! A product holds descriptor/table storage only; its material owns real targets.
use super::*;
use crate::{
    BindingLayout,
    context::Context,
    descriptor::{HeapPlan, layout::Qualified},
};
use native_vk::graphics::GraphicsHeapBindingProduct;
use smallvec::SmallVec;
use std::{
    mem::{size_of, size_of_val},
    sync::Weak,
};

const PRODUCT_LRU: usize = 16;

struct Current {
    context: Weak<Context>,
    live: Weak<Qualified>,
    bindings: SmallVec<[BindingLayout; 4]>,
    native: GraphicsHeapBindingProduct,
}

#[derive(Default)]
pub(super) struct Products(Mutex<SmallVec<[Current; 1]>>);

#[inline]
fn weak_matches<T>(weak: &Weak<T>, live: &Arc<T>) -> bool {
    weak.strong_count() != 0 && std::ptr::eq(weak.as_ptr(), Arc::as_ptr(live))
}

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
        for i in 0..slots.len() {
            if weak_matches(&slots[i].context, ctx) {
                let same = weak_matches(&slots[i].live, live);
                if same
                    || slots[i]
                        .bindings
                        .iter()
                        .all(|binding| live.bindings.get(&binding.binding) == Some(binding))
                {
                    if !same {
                        slots[i].live = Arc::downgrade(live);
                    }
                    let native = slots[i].native.clone();
                    if i != 0 {
                        slots[..=i].rotate_right(1);
                    }
                    return Ok(Some(native));
                }
            }
        }
        // Membership belongs to construction, including currently empty sparse
        // bindings. No descriptor row is rediscovered merely to build this key.
        // Build inline on the stack to avoid heap allocation before `plan.product`
        // succeeds and for the common <= 4 binding material case.
        let mut bindings: SmallVec<[BindingLayout; 4]> =
            SmallVec::with_capacity(self.0.binding_ids.len());
        for binding in &self.0.binding_ids {
            let layout = live
                .bindings
                .get(binding)
                .copied()
                .ok_or(Error::Invalid("heap material has absent live binding"))?;
            bindings.push(layout);
        }
        let Some(native) = plan.product(ctx, schema, self, live, &bindings)? else {
            return Ok(None);
        };
        let spill_bytes = if bindings.spilled() {
            size_of_val(bindings.as_slice())
        } else {
            0
        };
        let bytes = size_of::<Current>() + spill_bytes;
        // Drop dead context entries first so their retained budget is returned.
        slots.retain(|c| c.context.strong_count() != 0);
        // Retain up to PRODUCT_LRU recent layout products in LRU order so
        // multi-layout materials do not thrash. Existing composed snapshots own
        // their successful product independently.
        if native.retain(bytes) {
            if slots.len() >= PRODUCT_LRU {
                slots.pop();
            }
            slots.insert(
                0,
                Current {
                    context: Arc::downgrade(ctx),
                    live: Arc::downgrade(live),
                    bindings,
                    native: native.clone(),
                },
            );
        }
        Ok(Some(native))
    }
}
