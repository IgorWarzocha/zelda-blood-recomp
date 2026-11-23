//! Immutable executable layout survives each invocation's new root values.
use super::*;

impl Assembly {
    pub(super) fn new(stages: pipelines::StageSet<Arc<StagePacket>>, caps: &nvn::GpuCaps) -> Self {
        let (layouts, schema) = nvn::DescriptorLayout::graphics_combination(
            stages
                .each_ref()
                .map(|stage| stage.as_ref().map(|stage| &stage.layout)),
            caps,
        );
        let selector = rate::selector(&stages);
        let mut uses = Vec::new();
        let materials = stages
            .iter()
            .flatten()
            .map(|s| &s.materials)
            .filter(|m| !m.is_empty());
        let mut stages_with_material = materials.clone();
        let materials = match (stages_with_material.next(), stages_with_material.next()) {
            (None, _) => Arc::default(),
            (Some(only), None) => Arc::clone(only),
            _ => materials.flat_map(|s| s.iter().cloned()).collect(),
        };
        let mut null_checks = Vec::new();
        let mut qualifiers = Vec::new();
        let mut diagnostic_sources: Option<Vec<[u8; 32]>> = None;
        let mut readonly_storage = None;
        let mut roots = [0; 8];
        for stage in stages.iter().flatten() {
            roots[stage.artifact.stage.native_index()] = stage.root;
            uses.extend_from_slice(&stage.uses);
            null_checks.extend_from_slice(&stage.null_checks);
            qualifiers.extend_from_slice(&stage.qualifiers);
            if let Some(storage) = &stage.readonly_storage {
                readonly_storage
                    .get_or_insert_with(Vec::new)
                    .push(storage.clone());
            }
            if let Some(sources) = &stage.diagnostic_sources {
                diagnostic_sources
                    .get_or_insert_with(Vec::new)
                    .extend_from_slice(sources);
            }
        }
        Self {
            selector,
            stages,
            packet: ShaderPacket {
                readonly_storage: readonly_storage.map(Into::into),
                diagnostic_sources: diagnostic_sources.map(Into::into),
                null_checks: null_checks.into(),
                roots,
                uses: uses.into(),
                materials,
                qualifiers: qualifiers.into(),
            },
            layouts,
            schema,
        }
    }

    pub(super) fn matches(&self, stages: &pipelines::StageSet<Arc<StagePacket>>) -> bool {
        self.stages.iter().zip(stages).all(|(a, b)| match (a, b) {
            (Some(a), Some(b)) => a.same_physical(b),
            (None, None) => true,
            _ => false,
        })
    }
}
