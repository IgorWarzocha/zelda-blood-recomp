//! One original publication validates its exact row groups before lending tables.
use super::*;
pub(super) struct Inputs<'a> {
    pub groups: BTreeMap<u32, (u32, Vec<(u32, &'a HeapDescriptor)>)>,
    pub original: BTreeMap<u32, &'a GraphicsHeapBindingArray>,
}
impl<'a> Inputs<'a> {
    pub fn new(
        device: &RetainedDevice,
        plan: &GraphicsHeapPlan,
        extents: &[(u32, u32)],
        rows: &[(u32, u32, &'a HeapDescriptor)],
        complete: &[(u32, &'a GraphicsHeapBindingArray)],
    ) -> Result<Self, Error> {
        let mut groups = BTreeMap::<u32, (u32, Vec<(u32, &HeapDescriptor)>)>::new();
        for &(binding, end) in extents {
            if end == 0
                || !plan.0.bindings.contains_key(&binding)
                || groups.insert(binding, (end, Vec::new())).is_some()
            {
                return Err(Error::Pipeline);
            }
        }
        for &(binding, element, descriptor) in rows {
            let (end, group) = groups.get_mut(&binding).ok_or(Error::Missing)?;
            if element >= *end
                || descriptor.owner != device.owner.owner
                || descriptor.kind != plan.0.bindings[&binding].kind
            {
                return Err(Error::Pipeline);
            }
            group.push((element, descriptor));
        }
        let mut original = BTreeMap::new();
        for &(binding, array) in complete {
            let (end, selected) = groups.get(&binding).ok_or(Error::Missing)?;
            if !selected.is_empty()
                || !array.qualifies(device, plan.0.bindings[&binding].kind, *end)
                || original.insert(binding, array).is_some()
            {
                return Err(Error::Pipeline);
            }
        }
        for (_, rows) in groups.values_mut() {
            rows.sort_unstable_by_key(|row| row.0);
            if rows.windows(2).any(|pair| pair[0].0 == pair[1].0) {
                return Err(Error::Pipeline);
            }
        }
        Ok(Self { groups, original })
    }
}
