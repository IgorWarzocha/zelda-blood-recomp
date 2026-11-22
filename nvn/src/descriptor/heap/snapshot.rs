//! Bind current exact rows while lending complete original arrays directly.
use super::*;
use native_vk::graphics::GraphicsHeapBindingArray;
use std::collections::BTreeSet;

struct Row<'a> {
    binding: u32,
    element: u32,
    bytes: Encoded<'a>,
    original: Option<&'a Descriptor>,
}
impl HeapPlan {
    pub(super) fn snapshot(
        &self,
        ctx: &Context,
        schema: &BTreeMap<u32, BindingLayout>,
        materials: &[DescriptorMaterial],
        layouts: &[BindingLayout],
    ) -> Result<GraphicsHeapSnapshot, Error> {
        let mut capacities = BTreeMap::new();
        for row in layouts {
            let b = schema
                .get(&row.binding)
                .ok_or(Error::Invalid("heap layout has absent binding"))?;
            if b.kind != row.kind
                || b.stages != row.stages
                || b.runtime != row.runtime
                || row.count == 0
                || (!b.runtime && b.count != row.count)
                || capacities.insert(row.binding, row.count).is_some()
            {
                return Err(Error::Invalid("heap live layout does not match schema"));
            }
        }
        if capacities.len() != schema.len() {
            return Err(Error::Invalid("heap live layout omitted schema binding"));
        }
        let mut occupied = BTreeMap::<u32, (u32, u32, Option<usize>)>::new();
        let mut bytes = Vec::new();
        let mut original_groups = Vec::new();
        for (supplier, material) in materials.iter().enumerate() {
            for d in material.descriptors() {
                let b = schema
                    .get(&d.binding)
                    .ok_or(Error::Invalid("heap descriptor has absent binding"))?;
                if d.element >= capacities[&d.binding] {
                    return Err(Error::Invalid(
                        "descriptor exceeds live heap binding capacity",
                    ));
                }
                occupy(&mut occupied, d.binding, 1, d.element + 1, supplier)?;
                bytes.push(Row {
                    binding: d.binding,
                    element: d.element,
                    bytes: self.encode(ctx, b.kind, d)?,
                    original: Some(d),
                });
            }
            for group in material.sampled_arrays() {
                let b = schema
                    .get(&group.binding())
                    .ok_or(Error::Invalid("heap sampled array has absent binding"))?;
                let count = u32::try_from(group.count())
                    .map_err(|_| Error::Invalid("sampled array count overflow"))?;
                if b.kind != vk::DescriptorType::SAMPLED_IMAGE
                    || count > capacities[&group.binding()]
                {
                    return Err(Error::Invalid(
                        "sampled array does not match live heap schema",
                    ));
                }
                let array = group.heap(ctx)?;
                occupy(&mut occupied, group.binding(), count, count, supplier)?;
                original_groups.push((group.binding(), array));
            }
            for group in material.sampler_groups() {
                let b = schema
                    .get(&group.binding())
                    .ok_or(Error::Invalid("heap sampler array has absent binding"))?;
                let count = u32::try_from(group.count())
                    .map_err(|_| Error::Invalid("sampler array count overflow"))?;
                if b.kind != vk::DescriptorType::SAMPLER || count > capacities[&group.binding()] {
                    return Err(Error::Invalid(
                        "sampler array does not match live heap schema",
                    ));
                }
                // Device and original zero-origin ordinals were checked once
                // when this immutable product was built.
                let array = group.heap(ctx)?;
                occupy(&mut occupied, group.binding(), count, count, supplier)?;
                original_groups.push((group.binding(), array));
            }
        }
        let mut extents = Vec::with_capacity(capacities.len());
        for (binding, count) in &capacities {
            let b = &schema[binding];
            let sparse = materials.iter().any(|m| m.sparse(*binding));
            if sparse && (!b.runtime || b.kind != vk::DescriptorType::SAMPLED_IMAGE) {
                return Err(Error::Invalid(
                    "heap sparse material requires sampled runtime array",
                ));
            }
            let (written, end, _) = occupied.get(binding).copied().unwrap_or_default();
            if !sparse && written != *count {
                return Err(Error::Invalid(
                    "heap descriptor packet missing required entries",
                ));
            }
            extents.push((*binding, if sparse { end.max(1) } else { *count }));
        }
        let resident = self.vk.uses_resident_heap();
        let mut complete: Vec<(u32, &GraphicsHeapBindingArray)> = Vec::new();
        let mut complete_bindings = BTreeSet::new();
        for (binding, array) in original_groups {
            let (written, end, _) = occupied[&binding];
            if resident
                && written == array.count()
                && end == array.count()
                && capacities[&binding] == array.count()
            {
                complete.push((binding, array));
                complete_bindings.insert(binding);
            } else {
                // Mixed suppliers and nonresident mappings require composition.
                // This is the explicit fallback, not the ordinary array path.
                bytes.extend(array.fallback_rows().map(|(element, row)| Row {
                    binding,
                    element,
                    bytes: Encoded::Borrowed(row),
                    original: None,
                }));
            }
        }
        let mut rows = Vec::with_capacity(bytes.len());
        for row in &bytes {
            if resident
                && capacities[&row.binding] == 1
                && occupied[&row.binding].0 == 1
                && row.element == 0
                && let Some(descriptor) = row.original
                && let Some(array) =
                    self.singleton(ctx, schema[&row.binding].kind, descriptor, row.bytes.get())?
            {
                complete.push((row.binding, array));
                complete_bindings.insert(row.binding);
                continue;
            }
            rows.push((row.binding, row.element, row.bytes.get()));
        }
        let mut arrays = Vec::new();
        if resident {
            for (&binding, (_, _, owner)) in &occupied {
                if complete_bindings.contains(&binding) {
                    continue;
                }
                // A selected sparse product still follows its actual supplier.
                // Mixed material suppliers keep the private composition path.
                let Some(supplier) = owner else { continue };
                if let Some(array) = materials[*supplier].heap_array(
                    binding,
                    capacities[&binding],
                    &ctx.renderer,
                    &self.vk,
                )? {
                    arrays.push((binding, array));
                }
            }
        }
        let snapshot = ctx
            .renderer
            .graphics_heap_snapshot(&self.vk, &extents, &rows, &arrays, &complete)
            .map_err(error)?;
        ctx.heap_plans.note_snapshot(
            occupied.values().map(|row| row.0 as usize).sum(),
            capacities.values().map(|&n| u64::from(n)).sum(),
            extents.iter().map(|r| u64::from(r.1)).sum(),
            snapshot.allocation_bytes(),
        );
        Ok(snapshot)
    }
}
fn occupy(
    occupied: &mut BTreeMap<u32, (u32, u32, Option<usize>)>,
    binding: u32,
    added: u32,
    end: u32,
    supplier: usize,
) -> Result<(), Error> {
    let (count, old_end, owner) = occupied.entry(binding).or_insert((0, 0, Some(supplier)));
    if *owner != Some(supplier) {
        *owner = None;
    }
    *count = count
        .checked_add(added)
        .ok_or(Error::Invalid("descriptor count overflow"))?;
    *old_end = (*old_end).max(end);
    Ok(())
}
