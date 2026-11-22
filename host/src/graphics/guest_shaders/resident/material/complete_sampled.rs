//! One complete read-only catalogue lends original ready pages and a device table.
//! This path retains full read effects. It never substitutes for sparse selection.
use super::*;
use crate::graphics::guest_shaders::descriptors::Group;

pub(super) fn lend(
    group: &Group<CheckedView>,
    first: usize,
    stats: &NativeRows,
    device: &mut Device,
) -> Result<Option<nvn::SampledBinding>, BootFault> {
    let Some(catalogue) = group.elements.catalogue() else {
        return Ok(None);
    };
    let _build = catalogue
        .complete
        .get()
        .is_none()
        .then(|| catalogue.native_build.lock().map_err(fault))
        .transpose()?;
    if catalogue.complete.get().is_none() {
        let mut pages = Vec::with_capacity(catalogue.entries.pages.len());
        for page in &catalogue.entries.pages {
            let _page = page
                .complete
                .get()
                .is_none()
                .then(|| page.native_build.lock().map_err(fault))
                .transpose()?;
            if page.complete.get().is_none() {
                let mut views = Vec::with_capacity(page.entries.len());
                for (_, (checked, access)) in &page.entries {
                    let CheckedView::Image(image) = checked else {
                        return Err(fault("null slot in complete sampled page"));
                    };
                    if *access != n::ACCESS_READ {
                        return Err(fault("writable row in complete sampled page"));
                    }
                    views.push(image.realize_prepared(device)?);
                }
                stats.complete_page(views.len());
                let native = Arc::new(nvn::SampledPage::new(views).map_err(fault)?);
                let _ = page.complete.set(native);
            }
            pages.push(page.complete.get().unwrap().clone());
        }
        let array = Arc::new(nvn::SampledArray::new(pages).map_err(fault)?);
        stats.complete_build(array.len());
        let _ = catalogue.complete.set(array);
    }
    let array = catalogue.complete.get().unwrap();
    stats.complete_lend(array.len());
    Ok(Some(
        nvn::SampledBinding::new(group.declaration.binding, first, array.clone()).map_err(fault)?,
    ))
}
