//! Canonical physical views survive temporary current-view wrappers.
//! Original images nominate cells weakly. Retained physical handles own cells,
//! whose return links are weak; no cache retains current resource authority.
use super::{RetainedView, TextureView, TextureViewInfo, View, aspects, retained::Physical};
use crate::{Error, Preparation, Surface};
use ash::vk;
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicU64, Ordering},
    },
};

#[derive(Default)]
pub(crate) struct Views {
    cells: Mutex<HashMap<TextureViewInfo, Weak<Publication>>>,
}
#[derive(Default)]
pub(super) struct Publication {
    state: Mutex<Published>,
}
#[derive(Default)]
struct Published {
    view: Weak<View>,
    physical: Weak<Physical>,
}
impl Views {
    fn publication(&self, info: &TextureViewInfo) -> Result<Arc<Publication>, Error> {
        let mut cells = self
            .cells
            .lock()
            .map_err(|_| Error::Invalid("image view nominations poisoned"))?;
        if let Some(cell) = cells.get(info).and_then(Weak::upgrade) {
            return Ok(cell);
        }
        // Current wrappers and retained physical handles keep their own cells.
        // Prune expired nominations so this cannot become image-view history.
        let before = cells.len();
        cells.retain(|_, cell| cell.strong_count() != 0);
        COUNTS
            .pruned
            .fetch_add((before - cells.len()) as u64, Ordering::Relaxed);
        if cells.len() < cells.capacity() / 4 {
            cells.shrink_to_fit();
        }
        let cell = Arc::new(Publication::default());
        cells.insert(info.clone(), Arc::downgrade(&cell));
        Ok(cell)
    }
}

pub(super) fn prepare(
    preparation: &Preparation,
    surface: &Surface,
    info: TextureViewInfo,
) -> Result<TextureView, Error> {
    COUNTS.requests.fetch_add(1, Ordering::Relaxed);
    let result = prepare_owned(preparation, surface, info);
    if result.is_err() {
        COUNTS.failures.fetch_add(1, Ordering::Relaxed);
    }
    result
}
fn prepare_owned(
    preparation: &Preparation,
    surface: &Surface,
    info: TextureViewInfo,
) -> Result<TextureView, Error> {
    if !Arc::ptr_eq(preparation.context(), &surface.0.ctx) {
        return Err(Error::WrongDevice);
    }
    let cell = surface.0.views.publication(&info)?;
    // This per-descriptor construction cell is independent of the image's
    // nomination/lifetime locks. Vulkan allocation never holds those locks.
    let mut current = cell
        .state
        .lock()
        .map_err(|_| Error::Invalid("image view publication poisoned"))?;
    if let Some(view) = current.view.upgrade() {
        COUNTS.lends.fetch_add(1, Ordering::Relaxed);
        return Ok(TextureView(view));
    }
    let physical = if let Some(physical) = current.physical.upgrade() {
        COUNTS.lends.fetch_add(1, Ordering::Relaxed);
        RetainedView(physical)
    } else {
        let physical = create(surface, info, cell.clone())?;
        current.physical = Arc::downgrade(&physical.0);
        COUNTS.builds.fetch_add(1, Ordering::Relaxed);
        physical
    };
    let view = TextureView(Arc::new(View {
        handle: physical.handle(),
        info: physical.0.info.clone(),
        heap: physical.0.heap.clone(),
        physical,
        surface: surface.clone(),
        effects: Default::default(),
        heap_singletons: Default::default(),
    }));
    current.view = Arc::downgrade(&view.0);
    Ok(view)
}

fn create(
    surface: &Surface,
    info: TextureViewInfo,
    publication: Arc<Publication>,
) -> Result<RetainedView, Error> {
    let image = &surface.0;
    let layer_limit =
        if image.info.kind == vk::ImageType::TYPE_3D && info.kind != vk::ImageViewType::TYPE_3D {
            image
                .extent
                .depth
                .checked_shr(info.levels.start)
                .unwrap_or(0)
                .max(1)
        } else {
            image.info.layers
        };
    if info.levels.is_empty()
        || info.levels.end > image.info.levels
        || info.layers.is_empty()
        || info.layers.end > layer_limit
        || info.aspects.is_empty()
        || !aspects(image.format).contains(info.aspects)
    {
        return Err(Error::Invalid("image view subresource range"));
    }
    let [r, g, b, a] = info.swizzle;
    let format = if image.astc.is_some() {
        if info.format != image.info.format || info.usage != vk::ImageUsageFlags::SAMPLED {
            return Err(Error::Invalid("incompatible decoded ASTC view"));
        }
        image.format
    } else {
        info.format
    };
    let range = vk::ImageSubresourceRange::default()
        .aspect_mask(info.aspects)
        .base_mip_level(info.levels.start)
        .level_count(info.levels.end - info.levels.start)
        .base_array_layer(info.layers.start)
        .layer_count(info.layers.end - info.layers.start);
    if info.usage.is_empty() || !image.info.usage.contains(info.usage) {
        return Err(Error::Loader(format!(
            "view usage outside image usage: image={:?} {:?} {:?} samples={} extent={:?} view={:?} {:?} {:?} levels={:?} layers={:?}",
            image.info.format,
            image.info.kind,
            image.info.usage,
            image.info.samples,
            image.extent,
            info.format,
            info.kind,
            info.usage,
            info.levels,
            info.layers
        )));
    }
    let mut usage = vk::ImageViewUsageCreateInfo::default().usage(info.usage);
    let create = vk::ImageViewCreateInfo::default()
        .push_next(&mut usage)
        .image(image.handle)
        .view_type(info.kind)
        .format(format)
        .components(vk::ComponentMapping { r, g, b, a })
        .subresource_range(range);
    let heap = crate::descriptor::image_heap_descriptors(&image.ctx, &create, info.usage)?;
    let handle = unsafe { image.ctx.vk.create_image_view(&create, None) }?;
    Ok(RetainedView::new(surface, handle, info, heap, publication))
}

struct Counts {
    requests: AtomicU64,
    builds: AtomicU64,
    lends: AtomicU64,
    failures: AtomicU64,
    pruned: AtomicU64,
}
static COUNTS: Counts = Counts {
    requests: AtomicU64::new(0),
    builds: AtomicU64::new(0),
    lends: AtomicU64::new(0),
    failures: AtomicU64::new(0),
    pruned: AtomicU64::new(0),
};
pub(super) fn totals() -> [u64; 5] {
    [
        &COUNTS.requests,
        &COUNTS.builds,
        &COUNTS.lends,
        &COUNTS.failures,
        &COUNTS.pruned,
    ]
    .map(|count| count.load(Ordering::Relaxed))
}
