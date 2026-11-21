//! The material owns its executable ABI. Changing a draw's roots or launch
//! arguments does not re-specialize the same typed image and sampler rows.
use super::*;
use std::sync::{Mutex, Weak};

#[derive(Default)]
pub(super) struct Executables(Mutex<VecDeque<Executable>>);

struct Executable {
    source: Arc<n::Source>,
    graphics: Option<Arc<GraphicsInterface>>,
    artifact: Weak<n::Artifact>,
    artifact_use: Option<n::ArtifactUse>,
    link: Arc<StageLink>,
}

impl Material {
    pub(in crate::graphics::guest_shaders) fn executable(
        &self,
        compilation: &mut Compilation,
        source: &Arc<n::Source>,
        graphics: Option<&Arc<GraphicsInterface>>,
        caps: &nvn::GpuCaps,
    ) -> Result<(Arc<n::Artifact>, Arc<StageLink>), BootFault> {
        let stage = source.info().map_err(fault)?.stage;
        let mut entries = self.executables.0.lock().unwrap();
        let capacity = entries.capacity();
        let hit = entries.iter().enumerate().find_map(|(index, entry)| {
            let same = Arc::ptr_eq(&entry.source, source)
                && match (&entry.graphics, graphics) {
                    (None, None) => true,
                    (Some(a), Some(b)) => Arc::ptr_eq(a, b) || a.same_stage(b, stage),
                    _ => false,
                };
            same.then(|| entry.artifact.upgrade().map(|artifact| (index, artifact)))
                .flatten()
        });
        let (entry, artifact) = if let Some((hit, artifact)) = hit {
            let entry = entries.remove(hit).unwrap();
            if let Some(receipt) = entry.artifact_use {
                compilation.compiler.touch_artifact(receipt, &artifact);
            }
            compilation.material_link_hits += 1;
            (entry, artifact)
        } else {
            let mut specialization = n::Specialization::default();
            if let Some(graphics) = graphics {
                graphics.specialize(stage, &mut specialization);
            }
            self.descriptors.specialize(&mut specialization);
            let specialization =
                super::super::super::startup::capability_spec(source, specialization, caps)?;
            let (artifact, link, artifact_use) =
                compilation.compile(source, &specialization, caps)?;
            compilation.material_link_builds += 1;
            let entry = Executable {
                source: source.clone(),
                graphics: graphics.cloned(),
                artifact: Arc::downgrade(&artifact),
                artifact_use,
                link,
            };
            (entry, artifact)
        };
        let result = (artifact, entry.link.clone());
        entries.push_front(entry);
        // Materials already have a metadata byte budget. Keep
        // a small set of IO variants within that owner, not draw-root variants.
        // Weak artifacts remain subject to the existing compiler byte budget.
        entries.truncate(8);
        if entries.capacity() != capacity {
            self.metadata_changed();
        }
        Ok(result)
    }
}

impl Executables {
    pub(super) fn capacity_bytes(&self) -> usize {
        self.0.lock().unwrap().capacity() * std::mem::size_of::<Executable>()
    }
}
