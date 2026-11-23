//! The immutable material lends its qualified executable directly. New
//! material types can still use the procedure's cross-material type index.
use super::*;
use std::sync::{Mutex, Weak};

#[derive(Default)]
pub(super) struct Executables(Mutex<VecDeque<Executable>>);

struct Executable {
    source: Arc<n::Source>,
    graphics: Option<Arc<GraphicsInterface>>,
    caps: startup::ShaderCaps,
    readonly_constant_banks: u32,
    qualified_constant_domain: bool,
    artifact: Weak<n::Artifact>,
    artifact_use: Option<n::ArtifactUse>,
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
    pub(in crate::graphics::guest_shaders) fn cached_executable(
        &self,
        compilation: &mut Compilation,
        source: &Arc<n::Source>,
        graphics: Option<&Arc<GraphicsInterface>>,
        readonly_constant_banks: u32,
        qualified_constant_domain: bool,
        caps: &nvn::GpuCaps,
    ) -> Result<Option<(Arc<n::Artifact>, Arc<StageLink>)>, BootFault> {
        let stage = source.info().map_err(fault)?.stage;
        let caps = startup::ShaderCaps::from(caps);
        let selected = {
            let mut entries = self.executables.0.lock().map_err(fault)?;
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
                    .then(|| entry.artifact.upgrade().map(|artifact| (index, artifact)))
                    .flatten()
            });
            let Some((index, artifact)) = hit else {
                return Ok(None);
            };
            let entry = entries.remove(index).unwrap();
            let selected = (artifact, entry.link.clone(), entry.artifact_use);
            entries.push_front(entry);
            selected
        };
        if let Some(receipt) = selected.2 {
            compilation.compiler.touch_artifact(receipt, &selected.0);
        }
        Ok(Some((selected.0, selected.1)))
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
    ) -> Result<(), BootFault> {
        let stage = source.info().map_err(fault)?.stage;
        let caps = startup::ShaderCaps::from(caps);
        let mut entries = self.executables.0.lock().map_err(fault)?;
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
            link: link.clone(),
        });
        if entries.capacity() != capacity {
            self.metadata_changed();
        }
        Ok(())
    }

    pub(in crate::graphics::guest_shaders) fn executable(
        &self,
        compilation: &mut Compilation,
        source: &Arc<n::Source>,
        graphics: Option<&Arc<GraphicsInterface>>,
        readonly_constant_banks: u32,
        qualified_constant_domain: bool,
        caps: &nvn::GpuCaps,
    ) -> Result<(Arc<n::Artifact>, Arc<StageLink>), BootFault> {
        if let Some(result) = self.cached_executable(
            compilation,
            source,
            graphics,
            readonly_constant_banks,
            qualified_constant_domain,
            caps,
        )? {
            compilation.material_link_hits += 1;
            return Ok(result);
        }
        let stage = source.info().map_err(fault)?.stage;
        let mut specialization = n::Specialization {
            readonly_constant_banks,
            qualified_constant_domain,
            ..Default::default()
        };
        if let Some(graphics) = graphics {
            graphics.specialize(stage, &mut specialization);
        }
        self.descriptors.specialize(&mut specialization);
        let specialization =
            super::super::super::startup::capability_spec(source, specialization, caps)?;
        let (artifact, link, artifact_use) = compilation.compile(source, &specialization, caps)?;
        compilation.material_link_builds += 1;
        self.remember_executable(
            source,
            graphics,
            readonly_constant_banks,
            qualified_constant_domain,
            caps,
            &artifact,
            &link,
            artifact_use,
        )?;
        Ok((artifact, link))
    }
}

impl Executables {
    pub(super) fn capacity_bytes(&self) -> usize {
        self.0.lock().unwrap().capacity() * std::mem::size_of::<Executable>()
    }
}
