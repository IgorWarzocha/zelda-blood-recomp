//! Bounded opt-in geometry receipts from original texture and native view owners.
//! These observations never acquire pixels, create a view or retain GPU storage.
use super::*;
use std::sync::{
    LazyLock, Mutex, Weak,
    atomic::{AtomicUsize, Ordering},
};

const LIMIT: usize = 4096;
static ENABLED: LazyLock<bool> = LazyLock::new(|| {
    let enabled = std::env::var("ZELDA_NVN_TEXTURE_PROVENANCE").as_deref() == Ok("1");
    if enabled {
        eprintln!("nvn.texture_provenance configured limit={LIMIT}");
    }
    enabled
});
static INITIALISED: AtomicUsize = AtomicUsize::new(0);
static SELECTED: AtomicUsize = AtomicUsize::new(0);
static VIEWS: AtomicUsize = AtomicUsize::new(0);
static CHOSEN: LazyLock<Mutex<BTreeMap<usize, Weak<Texture>>>> =
    LazyLock::new(|| Mutex::new(BTreeMap::new()));
struct ImageTrace {
    image: u64,
    owner: Weak<dyn Send + Sync>,
    local: AtomicUsize,
    material: AtomicUsize,
}
/// Keeps the original identity and diagnostic budget through acceptance,
/// without retaining the surface's device allocation.
#[derive(Clone)]
pub(in crate::graphics::guest_memory) struct TrackedImage(Arc<ImageTrace>);
static IMAGES: LazyLock<Mutex<BTreeMap<u64, TrackedImage>>> =
    LazyLock::new(|| Mutex::new(BTreeMap::new()));

pub(in crate::graphics::guest_memory) fn enabled() -> bool {
    *ENABLED
}

fn claim(counter: &AtomicUsize, kind: &str) -> bool {
    let n = counter.fetch_add(1, Ordering::Relaxed);
    if n == LIMIT {
        eprintln!("nvn.texture_provenance kind={kind} truncated=1 limit={LIMIT}");
    }
    n < LIMIT
}

fn relevant(desc: &TexDesc, layout: &Layout) -> bool {
    layout.layers > 1
        || desc.target == 2
        || layout::block_geometry(desc.format).is_ok_and(|b| b.width > 1 || b.height > 1)
}

pub(super) fn initialise(object: u64, caller: u64, texture: &Texture) {
    if !enabled() || !relevant(&texture.desc, &texture.layout) || !claim(&INITIALISED, "initialise")
    {
        return;
    }
    let d = texture.desc;
    let g = texture.layout;
    let ns = platform::time::now_ns().unwrap_or(0);
    eprintln!(
        "nvn.texture_provenance kind=initialise ns={ns} object={object:#x} texture={} caller={caller:#x} pool={} pool_flags={:#x} storage={:#x} target={} format={:#x} flags={:#x} samples={} width={} height={} depth={} levels={} stride={} packaged={} bytes={} layer_bytes={} layers={} alignment={} tile_h={} tile_d={}",
        texture.serial,
        texture.pool.serial,
        texture.pool.flags,
        texture.storage,
        d.target,
        d.format,
        d.flags,
        d.samples,
        d.width,
        d.height,
        d.depth,
        d.levels,
        d.stride,
        d.packaged,
        g.size,
        g.layer_size,
        g.layers,
        g.alignment,
        g.tile_h,
        g.tile_d,
    );
}

pub(super) fn realized(
    binding: &TextureBinding,
    usage: TextureUsage,
    info: &nvn::TextureViewInfo,
    view: &nvn::TextureView,
) {
    if !enabled() || !relevant(&binding.desc, &binding.layout) {
        return;
    }
    let surface = view.surface();
    let (image, weak) = surface.lifetime_key();
    let chosen = CHOSEN
        .lock()
        .unwrap()
        .contains_key(&(Arc::as_ptr(&binding.owner) as usize));
    if chosen || view.compressed_attachment_scale().is_some() {
        retain_image(image, weak);
    }
    if !claim(&VIEWS, "view") {
        return;
    }
    let usage = usage_name(usage);
    let ns = platform::time::now_ns().unwrap_or(0);
    eprintln!(
        "nvn.texture_provenance kind=view ns={ns} texture={} pool={} storage={:#x} image={image:x} role={usage} guest_format={:#x} view_format={} view_kind={} mip_start={} mip_end={} layer_start={} layer_end={} compressed_scale={:?}",
        binding.owner.serial,
        binding.owner.pool.serial,
        binding.storage,
        binding.view.format(binding.desc.format),
        info.format.as_raw(),
        info.kind.as_raw(),
        info.levels.start,
        info.levels.end,
        info.layers.start,
        info.layers.end,
        view.compressed_attachment_scale(),
    );
}

fn usage_name(usage: TextureUsage) -> &'static str {
    match usage {
        TextureUsage::Sampled => "sampled",
        TextureUsage::Storage => "storage",
        TextureUsage::Attachment => "attachment",
        TextureUsage::Rate => "rate",
    }
}

fn retain_image(image: u64, weak: Weak<dyn Send + Sync>) {
    let mut images = IMAGES.lock().unwrap();
    images.retain(|_, trace| trace.0.owner.strong_count() > 0);
    if images.len() < LIMIT {
        images.entry(image).or_insert_with(|| {
            TrackedImage(Arc::new(ImageTrace {
                image,
                owner: weak,
                local: AtomicUsize::new(0),
                material: AtomicUsize::new(0),
            }))
        });
    }
}

pub(in crate::graphics::guest_memory) fn tracked(image: u64) -> Option<TrackedImage> {
    if !enabled() {
        return None;
    }
    IMAGES
        .lock()
        .unwrap()
        .get(&image)
        .filter(|trace| trace.0.owner.strong_count() > 0)
        .cloned()
}

impl TrackedImage {
    // Each image keeps independent local-write and material-use prefixes.
    // Charge only after acceptance, using this original diagnostic owner.
    pub(in crate::graphics::guest_memory) fn claim_event(&self, material: bool) -> bool {
        const EVENTS: usize = 128;
        let trace = &self.0;
        let count = if material {
            &trace.material
        } else {
            &trace.local
        };
        let old = count.fetch_add(1, Ordering::Relaxed);
        if old == EVENTS {
            crate::graphics::guest_memory::lineage::emit(
                "image-truncated",
                format_args!(
                    "image={:x} scope={} limit={EVENTS}",
                    trace.image,
                    if material { "material" } else { "local" },
                ),
            );
        }
        old < EVENTS
    }
}

pub(super) fn selected(
    texture: &TextureBinding,
    usage: TextureUsage,
    info: &nvn::TextureViewInfo,
    realized: Option<&nvn::TextureView>,
    source: &[u8; 32],
    binding: u32,
) {
    if !enabled() || !relevant(&texture.desc, &texture.layout) {
        return;
    }
    let mut chosen = CHOSEN.lock().unwrap();
    chosen.retain(|_, owner| owner.strong_count() > 0);
    if chosen.len() < LIMIT {
        chosen
            .entry(Arc::as_ptr(&texture.owner) as usize)
            .or_insert_with(|| Arc::downgrade(&texture.owner));
    }
    drop(chosen);
    if let Some(view) = realized {
        let (image, weak) = view.surface().lifetime_key();
        retain_image(image, weak);
    }
    if !claim(&SELECTED, "selected") {
        return;
    }
    let source = crate::graphics::guest_memory::lineage::hex(source);
    eprintln!(
        "nvn.texture_provenance kind=selected source={source} binding={binding} texture={} pool={} storage={:#x} role={} mip_start={} mip_end={} layer_start={} layer_end={}",
        texture.owner.serial,
        texture.owner.pool.serial,
        texture.storage,
        usage_name(usage),
        info.levels.start,
        info.levels.end,
        info.layers.start,
        info.layers.end,
    );
}
