//! Prepare ordered readiness once at the catalogue's first admitted use.
use super::*;
use crate::graphics::guest_shaders::descriptors::Group;
use nvn::{SampledGroup, SampledRow, SampledRows};

pub(super) fn lend(
    group: &Group<CheckedView>,
    first: usize,
    fixed: impl Iterator<Item = u32>,
    descriptors: &mut Vec<(usize, Descriptor)>,
    stats: &NativeRows,
    device: &mut Device,
) -> Result<Option<SampledGroup>, BootFault> {
    let Some(catalogue) = group.elements.catalogue() else {
        return Ok(None);
    };
    // Catalogue membership is read-only and excludes synthetic null slots.
    let keys = group.elements.ordinal_keys();
    let fixed: Vec<_> = fixed
        .filter_map(|key| keys.binary_search(&key).ok())
        .collect();
    if fixed.len() == keys.len() {
        return Ok(None);
    }
    let binding = group.declaration.binding;
    let _build = catalogue
        .native
        .get()
        .is_none()
        .then(|| catalogue.native_build.lock().map_err(fault))
        .transpose()?;
    let native = if let Some(native) = catalogue.native.get() {
        for &i in &fixed {
            let row = native.get(i).expect("checked sampled catalogue ordinal");
            let view = match row {
                SampledRow::Ready(view) => view.clone(),
                SampledRow::Captured(_) => {
                    // This shared row was admitted from the same retained
                    // catalogue entry. Keep that original capture while its
                    // warm view is materialised without the queue owner.
                    let Some((CheckedView::Image(image), _)) = group.elements.get(&keys[i]) else {
                        return Err(fault("captured sampled row lost its catalogue owner"));
                    };
                    image.realize_prepared(device)?
                }
            };
            descriptors.push((first + i, eager(binding, i, view)));
        }
        native.clone()
    } else {
        let mut rows = Vec::with_capacity(keys.len());
        let mut required = fixed.iter().copied().peekable();
        for (i, (checked, _)) in group.elements.values().enumerate() {
            let CheckedView::Image(image) = checked else {
                return Err(fault("null slot in shared sampled catalogue"));
            };
            let row = if required.next_if_eq(&i).is_some() {
                // Fixed or guarded alternatives establish the original eager
                // import cut before publishing any shared readiness.
                let view = image.realize_prepared(device)?;
                descriptors.push((first + i, eager(binding, i, view.clone())));
                SampledRow::Ready(view)
            } else if image.prepare_ordered_detached(device)? {
                SampledRow::Captured(image.clone())
            } else {
                SampledRow::Ready(image.realize_prepared(device)?)
            };
            rows.push(row);
        }
        stats.classified(rows.len());
        let packed = catalogue.packed_owner();
        catalogue
            .publish_native(|| Arc::new(SampledRows::new(rows, packed.clone(), &packed.arrays)))
    };
    stats.lent(keys.len() - fixed.len());
    stats.expanded(fixed.len());
    Ok(Some(
        SampledGroup::new(native, binding, first, fixed).map_err(fault)?,
    ))
}

fn eager(binding: u32, element: usize, view: nvn::TextureView) -> Descriptor {
    Descriptor {
        binding,
        element: element as u32,
        write: false,
        value: DescriptorValue::Texture(view),
    }
}
