//! The original immutable live layout owns its schema qualification.
mod graphics;
mod shared;
use super::heap::HeapPlan;
use crate::{BindingLayout, Error};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{Arc, Mutex, Weak},
};

const QUALIFICATIONS: usize = 4;

#[derive(Clone)]
pub struct DescriptorLayout(Arc<Layout>);
struct Layout {
    rows: Arc<[BindingLayout]>,
    launch_key: std::sync::OnceLock<u64>,
    qualified: Mutex<VecDeque<Arc<Qualified>>>,
    compute_heap_schema: std::sync::OnceLock<DescriptorLayout>,
    graphics: Mutex<graphics::Combinations>,
}
pub(super) struct Qualified {
    schema: Weak<HeapPlan>,
    pub rows: Arc<[BindingLayout]>,
    pub bindings: BTreeMap<u32, BindingLayout>,
}
impl DescriptorLayout {
    /// Live rows keep their counts. Only the executable lookup uses this shape.
    pub fn compute_schema(&self, caps: &crate::GpuCaps) -> Self {
        if !BindingLayout::compute_heap(self, caps) || self.iter().all(|row| row.count == 0) {
            return self.clone();
        }
        self.0
            .compute_heap_schema
            .get_or_init(|| {
                self.iter()
                    .map(|row| BindingLayout { count: 0, ..*row })
                    .collect()
            })
            .clone()
    }
    pub(crate) fn launch_key(&self) -> u64 {
        *self.0.launch_key.get_or_init(|| {
            use std::hash::{Hash, Hasher};
            let mut hash = std::hash::DefaultHasher::new();
            self.0.rows.hash(&mut hash);
            hash.finish()
        })
    }
    pub fn same_owner(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
    pub(super) fn identity(&self) -> usize {
        Arc::as_ptr(&self.0) as usize
    }
    pub(super) fn qualify(
        &self,
        plan: &Arc<HeapPlan>,
        schema: &BTreeMap<u32, BindingLayout>,
    ) -> Result<Arc<Qualified>, Error> {
        let mut owners = self
            .0
            .qualified
            .lock()
            .map_err(|_| Error::Invalid("descriptor layout qualification poisoned"))?;
        if let Some(found) = owners.iter().find(|entry| {
            entry
                .schema
                .upgrade()
                .is_some_and(|old| Arc::ptr_eq(&old, plan))
        }) {
            return Ok(found.clone());
        }
        let mut bindings = BTreeMap::new();
        for row in self.iter() {
            let bound = schema
                .get(&row.binding)
                .ok_or(Error::Invalid("heap layout has absent binding"))?;
            if bound.kind != row.kind
                || bound.stages != row.stages
                || bound.runtime != row.runtime
                || row.count == 0
                || (!bound.runtime && bound.count != row.count)
                || bindings.insert(row.binding, *row).is_some()
            {
                return Err(Error::Invalid("heap live layout does not match schema"));
            }
        }
        if bindings.len() != schema.len() {
            return Err(Error::Invalid("heap live layout omitted schema binding"));
        }
        let qualified = Arc::new(Qualified {
            schema: Arc::downgrade(plan),
            rows: bindings.values().copied().collect(),
            bindings,
        });
        // Only scalar proofs are retained. Device plans remain weak, and other
        // admitted users keep their own proof after this small owner lane rotates.
        if owners.len() == QUALIFICATIONS {
            owners.pop_front();
        }
        owners.push_back(qualified.clone());
        Ok(qualified)
    }
    /// Reserve all bounded scalar qualification storage up front. Retention
    /// policy must not rescan the lazily populated maps on every invocation.
    pub fn metadata_bytes(&self) -> usize {
        use std::mem::{size_of, size_of_val};
        let rows = size_of_val(self.0.rows.as_ref()) + 2 * size_of::<usize>();
        size_of::<Layout>()
            + 2 * size_of::<usize>()
            + rows
            + QUALIFICATIONS
                * (size_of::<Arc<Qualified>>()
                    + size_of::<Qualified>()
                    + 2 * size_of::<usize>()
                    + rows
                    + crate::metadata::tree::<u32, BindingLayout>(self.len()))
    }
}
impl Default for DescriptorLayout {
    fn default() -> Self {
        Vec::<BindingLayout>::new().into()
    }
}
impl From<Vec<BindingLayout>> for DescriptorLayout {
    fn from(rows: Vec<BindingLayout>) -> Self {
        Arc::<[BindingLayout]>::from(rows).into()
    }
}
impl From<Arc<[BindingLayout]>> for DescriptorLayout {
    fn from(rows: Arc<[BindingLayout]>) -> Self {
        shared::layout(rows)
    }
}
impl DescriptorLayout {
    fn new(rows: Arc<[BindingLayout]>) -> Self {
        Self(Arc::new(Layout {
            launch_key: Default::default(),
            rows,
            qualified: Mutex::new(VecDeque::with_capacity(QUALIFICATIONS)),
            compute_heap_schema: Default::default(),
            graphics: Mutex::default(),
        }))
    }
}
impl FromIterator<BindingLayout> for DescriptorLayout {
    fn from_iter<T: IntoIterator<Item = BindingLayout>>(values: T) -> Self {
        values.into_iter().collect::<Vec<_>>().into()
    }
}
impl std::ops::Deref for DescriptorLayout {
    type Target = [BindingLayout];
    fn deref(&self) -> &Self::Target {
        &self.0.rows
    }
}
impl AsRef<[BindingLayout]> for DescriptorLayout {
    fn as_ref(&self) -> &[BindingLayout] {
        self
    }
}
impl PartialEq for DescriptorLayout {
    fn eq(&self, other: &Self) -> bool {
        self.same_owner(other) || self.as_ref() == other.as_ref()
    }
}
impl Eq for DescriptorLayout {}
impl std::fmt::Debug for DescriptorLayout {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.as_ref().fmt(f)
    }
}

impl std::hash::Hash for DescriptorLayout {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        std::hash::Hash::hash(self.as_ref(), state);
    }
}
