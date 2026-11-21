//! Physical ordinal arrays belong to original catalogues, independently of
//! current selected effects and descriptor-book admission.
use super::*;
use native_vk::graphics::{
    GraphicsHeapArray, GraphicsHeapArrayOwner, GraphicsHeapPlan, RetainedDevice,
};
/// One resource-free scalar catalogue nominates its current ordinal table.
#[derive(Default)]
pub struct SampledArrayOwner {
    owner: std::sync::OnceLock<Arc<GraphicsHeapArrayOwner>>,
}
impl SampledArrayOwner {
    pub(super) fn lend(&self, count: u32) -> Arc<GraphicsHeapArrayOwner> {
        let owner = self
            .owner
            .get_or_init(|| Arc::new(GraphicsHeapArrayOwner::new(count)));
        if owner.count() == count {
            owner.clone()
        } else {
            // A foreign count cannot acquire this scalar owner's ordinal proof.
            Arc::new(GraphicsHeapArrayOwner::new(count))
        }
    }
    pub fn visit_metadata(&self, visit: &mut dyn FnMut(usize, usize, usize) -> bool) {
        if let Some(owner) = self.owner.get() {
            visit(
                Arc::as_ptr(owner) as usize,
                owner.metadata_bytes() + 2 * std::mem::size_of::<usize>(),
                0,
            );
        }
    }
}
pub(super) type Arrays = Arc<Owners>;
#[derive(Default)]
pub(super) struct Owners {
    bindings: Mutex<Vec<(u32, Arc<GraphicsHeapArrayOwner>)>>,
}
pub(super) fn collect(groups: &[SampledGroup]) -> Arrays {
    let mut bindings = Vec::with_capacity(groups.len());
    for group in groups {
        match bindings.binary_search_by_key(
            &group.binding(),
            |v: &(u32, Arc<GraphicsHeapArrayOwner>)| v.0,
        ) {
            Ok(at) if Arc::ptr_eq(&bindings[at].1, group.heap_owner()) => {}
            Ok(at) => {
                bindings[at].1 = Arc::new(GraphicsHeapArrayOwner::new(
                    bindings[at].1.count().max(group.heap_count()),
                ));
            }
            Err(at) => bindings.insert(at, (group.binding(), group.heap_owner().clone())),
        }
    }
    Arc::new(Owners {
        bindings: Mutex::new(bindings),
    })
}
impl DescriptorMaterial {
    pub(crate) fn heap_array(
        &self,
        binding: u32,
        count: u32,
        device: &RetainedDevice,
        plan: &GraphicsHeapPlan,
    ) -> Result<Option<GraphicsHeapArray>, Error> {
        // The schema already established this exact live count. Publish one
        // small binding owner lazily, without another descriptor/catalogue scan.
        let owner = {
            let mut bindings = self
                .0
                .heap_arrays
                .bindings
                .lock()
                .map_err(|_| Error::Invalid("resident material array owner poisoned"))?;
            match bindings.binary_search_by_key(&binding, |v| v.0) {
                Ok(at) if bindings[at].1.count() >= count => bindings[at].1.clone(),
                Ok(_) => return Ok(None),
                Err(at) => {
                    let owner = Arc::new(GraphicsHeapArrayOwner::new(count));
                    bindings.insert(at, (binding, owner.clone()));
                    owner
                }
            }
        };
        owner.lend(device, plan).map_err(super::super::heap::error)
    }
}
pub(super) fn visit(arrays: &Arrays, visit: &mut impl FnMut(usize, usize, usize) -> bool) {
    let bindings = arrays.bindings.lock().unwrap_or_else(|p| p.into_inner());
    if !visit(
        Arc::as_ptr(arrays) as usize,
        std::mem::size_of::<Owners>()
            + 2 * std::mem::size_of::<usize>()
            + bindings.capacity() * std::mem::size_of::<(u32, Arc<GraphicsHeapArrayOwner>)>(),
        0,
    ) {
        return;
    }
    for (_, owner) in bindings.iter() {
        visit(
            Arc::as_ptr(owner) as usize,
            owner.metadata_bytes() + 2 * std::mem::size_of::<usize>(),
            0,
        );
    }
}
