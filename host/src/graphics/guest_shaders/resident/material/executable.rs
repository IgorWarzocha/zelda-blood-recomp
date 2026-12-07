//! The immutable material lends its qualified executable directly. New
//! material types can still use the procedure's cross-material type index.
use super::*;
use std::sync::{
    RwLock, Weak,
    atomic::{AtomicU64, Ordering::Relaxed},
};

#[derive(Default)]
pub(super) struct Executables(RwLock<VecDeque<Executable>>);

struct Executable {
    source: Arc<n::Source>,
    graphics: Option<Arc<GraphicsInterface>>,
    caps: startup::ShaderCaps,
    readonly_constant_banks: u32,
    qualified_constant_banks: u32,
    artifact: Weak<n::Artifact>,
    artifact_use: Option<n::ArtifactUse>,
    touched_epoch: AtomicU64,
    link: Arc<StageLink>,
}

impl Executable {
    fn matches(
        &self,
        source: &Arc<n::Source>,
        graphics: Option<&Arc<GraphicsInterface>>,
        stage: n::Stage,
        readonly_constant_banks: u32,
        qualified_constant_banks: u32,
        caps: startup::ShaderCaps,
    ) -> bool {
        self.caps == caps
            && self.readonly_constant_banks == readonly_constant_banks
            && self.qualified_constant_banks == qualified_constant_banks
            && Arc::ptr_eq(&self.source, source)
            && match (&self.graphics, graphics) {
                (None, None) => true,
                (Some(a), Some(b)) => Arc::ptr_eq(a, b) || a.same_stage(b, stage),
                _ => false,
            }
    }
}

const THREAD_MAT_EXEC_SETS: usize = 512;
const THREAD_MAT_EXEC_WAYS: usize = 2;
const THREAD_MAT_EXEC_LEN: usize = THREAD_MAT_EXEC_SETS * THREAD_MAT_EXEC_WAYS;

struct ThreadMatExecEntry {
    material: Weak<Material>,
    source: Weak<n::Source>,
    graphics: Option<Weak<GraphicsInterface>>,
    caps: startup::ShaderCaps,
    readonly_constant_banks: u32,
    qualified_constant_banks: u32,
    touch_epoch: u64,
    artifact: Weak<n::Artifact>,
    link: Arc<StageLink>,
}

struct ThreadMatExecs {
    /// Compact 8 KB L1-hot SoA tags parallel to `entries` (`0` = empty).
    tags: Vec<u64>,
    entries: Vec<Option<ThreadMatExecEntry>>,
}

impl ThreadMatExecs {
    const fn new() -> Self {
        Self {
            tags: Vec::new(),
            entries: Vec::new(),
        }
    }

    #[inline]
    fn ensure_init(&mut self) {
        if self.entries.is_empty() {
            self.tags.resize(THREAD_MAT_EXEC_LEN, 0);
            self.entries.resize_with(THREAD_MAT_EXEC_LEN, || None);
        }
    }
}

thread_local! {
    static THREAD_MATERIAL_EXECUTABLES: std::cell::RefCell<ThreadMatExecs> =
        const { std::cell::RefCell::new(ThreadMatExecs::new()) };
}

#[inline]
fn mat_exec_set_and_tag(
    material_ptr: usize,
    source_ptr: usize,
    readonly: u32,
    qualified: u32,
) -> (usize, u64) {
    let mut h = (material_ptr as u64).wrapping_mul(0x517c_c1b7_2722_0a95);
    h ^= (source_ptr as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    h ^= (u64::from(readonly) << 32) | u64::from(qualified);
    let mixed = h ^ (h >> 32);
    (
        ((mixed as usize) & (THREAD_MAT_EXEC_SETS - 1)) * THREAD_MAT_EXEC_WAYS,
        mixed.max(1),
    )
}

fn remember_thread_mat_exec(
    material: &Arc<Material>,
    source: &Arc<n::Source>,
    graphics: Option<&Arc<GraphicsInterface>>,
    caps: startup::ShaderCaps,
    readonly_constant_banks: u32,
    qualified_constant_banks: u32,
    touch_epoch: u64,
    artifact: &Arc<n::Artifact>,
    link: &Arc<StageLink>,
) {
    let mat_ptr = Arc::as_ptr(material);
    let src_ptr = Arc::as_ptr(source);
    let (base, tag) = mat_exec_set_and_tag(
        mat_ptr as usize,
        src_ptr as usize,
        readonly_constant_banks,
        qualified_constant_banks,
    );
    let fresh = ThreadMatExecEntry {
        material: Arc::downgrade(material),
        source: Arc::downgrade(source),
        graphics: graphics.map(Arc::downgrade),
        caps,
        readonly_constant_banks,
        qualified_constant_banks,
        touch_epoch,
        artifact: Arc::downgrade(artifact),
        link: link.clone(),
    };
    let evicted = THREAD_MATERIAL_EXECUTABLES.with(|cell| {
        let mut cache = cell.borrow_mut();
        cache.ensure_init();
        if cache.tags[base] == 0
            || cache.entries[base]
                .as_ref()
                .is_none_or(|e| e.material.strong_count() == 0 || e.artifact.strong_count() == 0)
        {
            cache.tags[base] = tag;
            return cache.entries[base].replace(fresh);
        }
        let prev_tag = std::mem::replace(&mut cache.tags[base], tag);
        cache.tags[base + 1] = prev_tag;
        let prev = cache.entries[base].replace(fresh);
        std::mem::replace(&mut cache.entries[base + 1], prev)
    });
    drop(evicted);
}

impl Material {
    /// Returns `(artifact, link, touch_receipt)` where `touch_receipt` is `Some`
    /// only if the compiler's retention epoch advanced since this entry was last touched.
    pub(in crate::graphics::guest_shaders) fn cached_executable(
        self: &Arc<Self>,
        source: &Arc<n::Source>,
        graphics: Option<&Arc<GraphicsInterface>>,
        stage: n::Stage,
        readonly_constant_banks: u32,
        qualified_constant_banks: u32,
        caps: &nvn::GpuCaps,
        touch_epoch: u64,
    ) -> Result<Option<(Arc<n::Artifact>, Arc<StageLink>, Option<n::ArtifactUse>)>, BootFault> {
        let caps = startup::ShaderCaps::from(caps);
        let mat_ptr = Arc::as_ptr(self);
        let src_ptr = Arc::as_ptr(source);
        let gfx_ptr = graphics.map(Arc::as_ptr);
        let (base, tag) = mat_exec_set_and_tag(
            mat_ptr as usize,
            src_ptr as usize,
            readonly_constant_banks,
            qualified_constant_banks,
        );
        let tls_hit = THREAD_MATERIAL_EXECUTABLES.with(|cell| {
            let mut cache = cell.borrow_mut();
            if cache.tags.is_empty() {
                return None;
            }
            for way in 0..THREAD_MAT_EXEC_WAYS {
                let idx = base + way;
                if cache.tags[idx] != tag {
                    continue;
                }
                let mut clear = false;
                if let Some(entry) = &cache.entries[idx]
                    && entry.material.as_ptr() == mat_ptr
                    && entry.source.as_ptr() == src_ptr
                    && entry.readonly_constant_banks == readonly_constant_banks
                    && entry.qualified_constant_banks == qualified_constant_banks
                    && entry.caps == caps
                    && entry.touch_epoch == touch_epoch
                    && match (&entry.graphics, gfx_ptr) {
                        (None, None) => true,
                        (Some(a), Some(b)) => a.as_ptr() == b,
                        _ => false,
                    }
                {
                    if let Some(artifact) = entry.artifact.upgrade() {
                        let link = entry.link.clone();
                        if way != 0 {
                            cache.tags.swap(base, idx);
                            cache.entries.swap(base, idx);
                        }
                        return Some((artifact, link));
                    }
                    clear = true;
                }
                if clear {
                    cache.tags[idx] = 0;
                    cache.entries[idx] = None;
                }
            }
            None
        });
        if let Some((artifact, link)) = tls_hit {
            return Ok(Some((artifact, link, None)));
        }
        let (index, artifact, link, touch) = {
            let entries = self.executables.0.read().map_err(fault)?;
            let hit = entries.iter().enumerate().find_map(|(index, entry)| {
                entry
                    .matches(
                        source,
                        graphics,
                        stage,
                        readonly_constant_banks,
                        qualified_constant_banks,
                        caps,
                    )
                    .then(|| {
                        entry.artifact.upgrade().map(|artifact| {
                            let touch = entry.artifact_use.filter(|_| {
                                entry.touched_epoch.load(Relaxed) != touch_epoch
                                    && entry.touched_epoch.swap(touch_epoch, Relaxed) != touch_epoch
                            });
                            (index, artifact, entry.link.clone(), touch)
                        })
                    })
                    .flatten()
            });
            let Some(hit) = hit else {
                return Ok(None);
            };
            hit
        };
        if index != 0
            && let Ok(mut entries) = self.executables.0.try_write()
            && let Some(pos) = entries.iter().position(|entry| {
                entry.matches(
                    source,
                    graphics,
                    stage,
                    readonly_constant_banks,
                    qualified_constant_banks,
                    caps,
                )
            })
            && pos != 0
        {
            let entry = entries.remove(pos).unwrap();
            entries.push_front(entry);
        }
        remember_thread_mat_exec(
            self,
            source,
            graphics,
            caps,
            readonly_constant_banks,
            qualified_constant_banks,
            touch_epoch,
            &artifact,
            &link,
        );
        Ok(Some((artifact, link, touch)))
    }

    /// The caller qualified the source/interface/type/constant-bank policy/caps
    /// product. Resource scope and current descriptor selection stay separate.
    pub(in crate::graphics::guest_shaders) fn remember_executable(
        &self,
        source: &Arc<n::Source>,
        graphics: Option<&Arc<GraphicsInterface>>,
        readonly_constant_banks: u32,
        qualified_constant_banks: u32,
        caps: &nvn::GpuCaps,
        artifact: &Arc<n::Artifact>,
        link: &Arc<StageLink>,
        artifact_use: Option<n::ArtifactUse>,
        touch_epoch: u64,
    ) -> Result<(), BootFault> {
        let stage = source.info().map_err(fault)?.stage;
        let caps = startup::ShaderCaps::from(caps);
        let mut entries = self.executables.0.write().map_err(fault)?;
        let capacity = entries.capacity();
        if let Some(index) = entries.iter().position(|entry| {
            entry.matches(
                source,
                graphics,
                stage,
                readonly_constant_banks,
                qualified_constant_banks,
                caps,
            )
        }) {
            entries.remove(index);
        }
        // Evict before insertion so the bounded index cannot grow a ninth
        // allocation slot merely to discard that same old tail.
        if entries.len() == 8 {
            entries.pop_back();
        }
        entries.push_front(Executable {
            source: source.clone(),
            graphics: graphics.cloned(),
            caps,
            readonly_constant_banks,
            qualified_constant_banks,
            artifact: Arc::downgrade(artifact),
            artifact_use,
            touched_epoch: AtomicU64::new(touch_epoch),
            link: link.clone(),
        });
        if entries.capacity() != capacity {
            self.metadata_changed();
        }
        Ok(())
    }
}

impl Executables {
    pub(super) fn capacity_bytes(&self) -> usize {
        self.0.read().unwrap().capacity() * std::mem::size_of::<Executable>()
    }
}
