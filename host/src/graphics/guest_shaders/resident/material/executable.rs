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
    qualified_constant_domain: bool,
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
        qualified_constant_domain: bool,
        caps: startup::ShaderCaps,
    ) -> bool {
        self.caps == caps
            && self.readonly_constant_banks == readonly_constant_banks
            && self.qualified_constant_domain == qualified_constant_domain
            && Arc::ptr_eq(&self.source, source)
            && match (&self.graphics, graphics) {
                (None, None) => true,
                (Some(a), Some(b)) => Arc::ptr_eq(a, b) || a.same_stage(b, stage),
                _ => false,
            }
    }
}

impl Material {
    /// Returns `(artifact, link, touch_receipt)` where `touch_receipt` is `Some`
    /// only if the compiler's retention epoch advanced since this entry was last touched.
    pub(in crate::graphics::guest_shaders) fn cached_executable(
        &self,
        source: &Arc<n::Source>,
        graphics: Option<&Arc<GraphicsInterface>>,
        readonly_constant_banks: u32,
        qualified_constant_domain: bool,
        caps: &nvn::GpuCaps,
        touch_epoch: u64,
    ) -> Result<Option<(Arc<n::Artifact>, Arc<StageLink>, Option<n::ArtifactUse>)>, BootFault> {
        let stage = source.info().map_err(fault)?.stage;
        let caps = startup::ShaderCaps::from(caps);
        let (index, artifact, link, touch) = {
            let entries = self.executables.0.read().map_err(fault)?;
            let hit = entries.iter().enumerate().find_map(|(index, entry)| {
                entry
                    .matches(
                        source,
                        graphics,
                        stage,
                        readonly_constant_banks,
                        qualified_constant_domain,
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
                    qualified_constant_domain,
                    caps,
                )
            })
            && pos != 0
        {
            let entry = entries.remove(pos).unwrap();
            entries.push_front(entry);
        }
        Ok(Some((artifact, link, touch)))
    }

    /// The caller qualified the source/interface/type/constant-bank policy/caps
    /// product. Resource scope and current descriptor selection stay separate.
    pub(in crate::graphics::guest_shaders) fn remember_executable(
        &self,
        source: &Arc<n::Source>,
        graphics: Option<&Arc<GraphicsInterface>>,
        readonly_constant_banks: u32,
        qualified_constant_domain: bool,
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
                qualified_constant_domain,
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
            qualified_constant_domain,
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
