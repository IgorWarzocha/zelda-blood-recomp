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
    sync::{
        Weak,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
};

static HOST: AtomicU64 = AtomicU64::new(0);
static HEAP: AtomicU64 = AtomicU64::new(0);
static BUILDS: AtomicU64 = AtomicU64::new(0);
static LENDS: AtomicU64 = AtomicU64::new(0);
static REQUALIFIED: AtomicU64 = AtomicU64::new(0);
static COMPOSED: AtomicU64 = AtomicU64::new(0);
static FALLBACKS: AtomicU64 = AtomicU64::new(0);
static REFUSALS: AtomicU64 = AtomicU64::new(0);
struct Charge {
    host: u64,
    heap: u64,
}
fn take(counter: &AtomicU64, bytes: u64, limit: u64) -> bool {
    counter
        .fetch_update(Relaxed, Relaxed, |old| {
            old.checked_add(bytes).filter(|&next| next <= limit)
        })
        .is_ok()
}
impl Charge {
    fn new(host: usize, heap: u64) -> Option<Self> {
        if !take(&HOST, host as u64, 32 * 1024 * 1024) {
            return None;
        }
        if !take(&HEAP, heap, 128 * 1024 * 1024) {
            HOST.fetch_sub(host as u64, Relaxed);
            return None;
        }
        Some(Self {
            host: host as u64,
            heap,
        })
    }
}
impl Drop for Charge {
    fn drop(&mut self) {
        HOST.fetch_sub(self.host, Relaxed);
        HEAP.fetch_sub(self.heap, Relaxed);
    }
}
struct Entry {
    context: Weak<Context>,
    bindings: Box<[BindingLayout]>,
    native: GraphicsHeapBindingProduct,
    _charge: Charge,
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
                    REQUALIFIED.fetch_add(1, Relaxed);
                    prior.live = Arc::downgrade(live);
                }
                LENDS.fetch_add(1, Relaxed);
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
        BUILDS.fetch_add(1, Relaxed);
        let bytes = size_of::<Entry>()
            + 2 * size_of::<usize>()
            + size_of_val(bindings.as_ref())
            + native.metadata_bytes();
        // Retain one current product, not a history of changing operands.
        // Existing composed snapshots own their successful product independently.
        current.take();
        if let Some(charge) = Charge::new(bytes, native.allocation_bytes()) {
            *current = Some(Current {
                live: Arc::downgrade(live),
                entry: Arc::new(Entry {
                    context: Arc::downgrade(ctx),
                    bindings,
                    native: native.clone(),
                    _charge: charge,
                }),
            });
        } else {
            REFUSALS.fetch_add(1, Relaxed);
        }
        Ok(Some(native))
    }
}
impl Products {
    pub(super) fn visit_metadata(&self, visit: &mut impl FnMut(usize, usize, usize) -> bool) {
        // Census borrows the published owner, then leaves publication unlocked.
        let entry = self
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|current| current.entry.clone());
        if let Some(entry) = entry
            && visit(
                Arc::as_ptr(&entry) as usize,
                size_of::<Entry>() + 2 * size_of::<usize>() + size_of_val(entry.bindings.as_ref()),
                0,
            )
        {
            entry.native.visit_metadata(visit);
        }
    }
}
pub(in crate::descriptor) fn composed() {
    COMPOSED.fetch_add(1, Relaxed);
}
pub(in crate::descriptor) fn fallback() {
    FALLBACKS.fetch_add(1, Relaxed);
}
pub fn binding_product_totals() -> impl std::fmt::Display {
    struct Totals([u64; 8]);
    impl std::fmt::Display for Totals {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            let layouts = crate::descriptor::layout::totals();
            let [
                builds,
                lends,
                requalified,
                composed,
                fallback,
                refused,
                host,
                heap,
            ] = self.0;
            write!(
                f,
                "native_binding_product_builds={builds} native_binding_product_lends={lends} native_binding_product_layout_checks={requalified} native_binding_product_compositions={composed} native_binding_product_fallbacks={fallback} native_binding_product_refusals={refused} native_binding_product_retained_host_bytes={host} native_binding_product_retained_private_bytes={heap} {layouts}"
            )
        }
    }
    Totals(
        [
            &BUILDS,
            &LENDS,
            &REQUALIFIED,
            &COMPOSED,
            &FALLBACKS,
            &REFUSALS,
            &HOST,
            &HEAP,
        ]
        .map(|counter| counter.load(Relaxed)),
    )
}
