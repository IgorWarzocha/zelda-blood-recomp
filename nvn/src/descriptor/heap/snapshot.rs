//! Bind current exact rows while lending complete original arrays directly.
use super::*;
use native_vk::graphics::GraphicsHeapBindingArray;

enum InlineVec<T: Copy + Default, const N: usize> {
    Inline { buf: [T; N], len: usize },
    Heap(Vec<T>),
}

impl<T: Copy + Default, const N: usize> Default for InlineVec<T, N> {
    fn default() -> Self {
        Self::Inline {
            buf: [T::default(); N],
            len: 0,
        }
    }
}

impl<T: Copy + Default, const N: usize> InlineVec<T, N> {
    #[inline]
    fn as_slice(&self) -> &[T] {
        match self {
            Self::Inline { buf, len } => &buf[..*len],
            Self::Heap(vec) => vec.as_slice(),
        }
    }

    #[inline]
    fn as_mut_slice(&mut self) -> &mut [T] {
        match self {
            Self::Inline { buf, len } => &mut buf[..*len],
            Self::Heap(vec) => vec.as_mut_slice(),
        }
    }

    #[inline]
    fn push(&mut self, value: T) {
        match self {
            Self::Inline { buf, len } if *len < N => {
                buf[*len] = value;
                *len += 1;
            }
            Self::Inline { buf, len } => {
                let mut vec = Vec::with_capacity(N * 2);
                vec.extend_from_slice(&buf[..*len]);
                vec.push(value);
                *self = Self::Heap(vec);
            }
            Self::Heap(vec) => vec.push(value),
        }
    }

    #[inline]
    fn len(&self) -> usize {
        match self {
            Self::Inline { len, .. } => *len,
            Self::Heap(vec) => vec.len(),
        }
    }
}

type OccupiedRow = (u32, u32, u32, Option<usize>);
type Occupied = InlineVec<OccupiedRow, 32>;

struct Row<'a> {
    binding: u32,
    element: u32,
    bytes: Encoded<'a>,
    original: Option<&'a Descriptor>,
}
impl HeapPlan {
    pub(super) fn snapshot<'a>(
        &self,
        ctx: &Context,
        schema: &BTreeMap<u32, BindingLayout>,
        materials: impl Iterator<Item = &'a DescriptorMaterial> + Clone,
        live: &super::super::layout::Qualified,
    ) -> Result<GraphicsHeapSnapshot, Error> {
        self.with_inputs(
            ctx,
            schema,
            materials,
            live,
            &live.rows,
            |extents, rows, arrays, complete| {
                ctx.renderer
                    .graphics_heap_snapshot(&self.vk, extents, rows, arrays, complete)
                    .map_err(error)
            },
        )
    }

    pub(in crate::descriptor) fn product(
        &self,
        ctx: &Context,
        schema: &BTreeMap<u32, BindingLayout>,
        material: &DescriptorMaterial,
        live: &super::super::layout::Qualified,
        bindings: &[BindingLayout],
    ) -> Result<Option<native_vk::graphics::GraphicsHeapBindingProduct>, Error> {
        self.with_inputs(
            ctx,
            schema,
            std::iter::once(material),
            live,
            bindings,
            |extents, rows, arrays, complete| {
                ctx.renderer
                    .graphics_heap_binding_product(&self.vk, extents, rows, arrays, complete)
                    .map_err(error)
            },
        )
    }

    fn with_inputs<'a, T>(
        &self,
        ctx: &Context,
        schema: &BTreeMap<u32, BindingLayout>,
        materials: impl Iterator<Item = &'a DescriptorMaterial> + Clone,
        live: &super::super::layout::Qualified,
        bindings: &[BindingLayout],
        finish: impl FnOnce(
            &[(u32, u32)],
            &[(u32, u32, &HeapDescriptor)],
            &[(u32, native_vk::graphics::GraphicsHeapArray)],
            &[(u32, &GraphicsHeapBindingArray)],
        ) -> Result<T, Error>,
    ) -> Result<T, Error> {
        // The original DescriptorLayout already established schema/kind/count
        // compatibility. This pass admits only a genuinely new material product.
        let capacities = &live.bindings;
        let mut occupied = Occupied::default();
        let mut descriptor_cap = 0usize;
        let mut group_cap = 0usize;
        for material in materials.clone() {
            descriptor_cap += material.descriptors().len();
            group_cap += material.sampled_arrays().len() + material.sampler_groups().len();
        }
        let mut bytes = Vec::with_capacity(descriptor_cap);
        let mut original_groups = Vec::with_capacity(group_cap);
        for (supplier, material) in materials.clone().enumerate() {
            for d in material.descriptors() {
                let b = schema
                    .get(&d.binding)
                    .ok_or(Error::Invalid("heap descriptor has absent binding"))?;
                if d.element >= capacities[&d.binding].count {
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
                    || count > capacities[&group.binding()].count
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
                if b.kind != vk::DescriptorType::SAMPLER
                    || count > capacities[&group.binding()].count
                {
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
        let mut extents = Vec::with_capacity(bindings.len());
        for row in bindings {
            let (binding, count) = (&row.binding, &row.count);
            let b = &schema[binding];
            let sparse = materials.clone().any(|m| m.sparse(*binding));
            if sparse && (!b.runtime || b.kind != vk::DescriptorType::SAMPLED_IMAGE) {
                return Err(Error::Invalid(
                    "heap sparse material requires sampled runtime array",
                ));
            }
            let (written, end, _) = occupied_get(&occupied, *binding);
            if !sparse && written != *count {
                return Err(Error::Invalid(
                    "heap descriptor packet missing required entries",
                ));
            }
            extents.push((*binding, if sparse { end.max(1) } else { *count }));
        }
        let resident = self.vk.uses_resident_heap();
        let mut complete: Vec<(u32, &GraphicsHeapBindingArray)> =
            Vec::with_capacity(original_groups.len());
        let mut complete_bindings = InlineVec::<u32, 32>::default();
        for (binding, array) in original_groups {
            let (written, end, _) = occupied_get(&occupied, binding);
            if resident
                && written == array.count()
                && end == array.count()
                && capacities[&binding].count == array.count()
            {
                complete.push((binding, array));
                if !complete_bindings.as_slice().contains(&binding) {
                    complete_bindings.push(binding);
                }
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
                && capacities[&row.binding].count == 1
                && occupied_get(&occupied, row.binding).0 == 1
                && row.element == 0
                && let Some(descriptor) = row.original
                && let Some(array) =
                    self.singleton(ctx, schema[&row.binding].kind, descriptor, row.bytes.get())?
            {
                complete.push((row.binding, array));
                if !complete_bindings.as_slice().contains(&row.binding) {
                    complete_bindings.push(row.binding);
                }
                continue;
            }
            rows.push((row.binding, row.element, row.bytes.get()));
        }
        let mut arrays = if resident {
            Vec::with_capacity(occupied.len().saturating_sub(complete_bindings.len()))
        } else {
            Vec::new()
        };
        if resident {
            for &(binding, written, end, owner) in occupied.as_slice() {
                if complete_bindings.as_slice().contains(&binding)
                    || (written == 1 && end == 1)
                {
                    continue;
                }
                // A selected sparse product still follows its actual supplier.
                // Mixed material suppliers keep the private composition path.
                let Some(supplier) = owner else { continue };
                if let Some(array) = materials.clone().nth(supplier).unwrap().heap_array(
                    binding,
                    capacities[&binding].count,
                    &ctx.renderer,
                    &self.vk,
                )? {
                    arrays.push((binding, array));
                }
            }
        }
        finish(&extents, &rows, &arrays, &complete)
    }
}
fn occupied_get(occupied: &Occupied, binding: u32) -> (u32, u32, Option<usize>) {
    occupied
        .as_slice()
        .iter()
        .find(|entry| entry.0 == binding)
        .map_or((0, 0, None), |&(_, count, end, owner)| (count, end, owner))
}
fn occupy(
    occupied: &mut Occupied,
    binding: u32,
    added: u32,
    end: u32,
    supplier: usize,
) -> Result<(), Error> {
    if let Some((_, count, old_end, owner)) = occupied
        .as_mut_slice()
        .iter_mut()
        .find(|entry| entry.0 == binding)
    {
        if *owner != Some(supplier) {
            *owner = None;
        }
        *count = count
            .checked_add(added)
            .ok_or(Error::Invalid("descriptor count overflow"))?;
        *old_end = (*old_end).max(end);
    } else {
        occupied.push((binding, added, end, Some(supplier)));
    }
    Ok(())
}
