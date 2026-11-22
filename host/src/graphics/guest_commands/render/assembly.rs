//! Immutable executable layout survives each invocation's new root values.
use super::*;

pub(super) struct Structure {
    artifacts: pipelines::StageSet<Arc<shader::native::Artifact>>,
    stages: pipelines::StageSet<nvn::DescriptorLayout>,
    selector: nvn::graphics::rate_palette::Selector,
    layouts: nvn::DescriptorLayout,
    schema: Arc<[BindingLayout]>,
}

impl Structure {
    fn new(stages: &pipelines::StageSet<Arc<StagePacket>>, caps: &nvn::GpuCaps) -> Self {
        let layouts: nvn::DescriptorLayout = stages
            .iter()
            .flatten()
            .flat_map(|s| s.layout.iter().cloned())
            .collect();
        Self {
            artifacts: stages
                .each_ref()
                .map(|s| s.as_ref().map(|s| s.artifact.clone())),
            stages: stages
                .each_ref()
                .map(|s| s.as_ref().map(|s| s.layout.clone())),
            selector: rate::selector(stages),
            schema: BindingLayout::graphics_schema(&layouts, caps),
            layouts,
        }
    }

    fn matches(&self, stages: &pipelines::StageSet<Arc<StagePacket>>) -> bool {
        self.artifacts.iter().zip(&self.stages).zip(stages).all(
            |((artifact, layout), stage)| match (artifact, layout, stage) {
                (Some(a), Some(l), Some(s)) => {
                    Arc::ptr_eq(a, &s.artifact) && (l.same_owner(&s.layout) || l == &s.layout)
                }
                (None, None, None) => true,
                _ => false,
            },
        )
    }
}

impl Assembly {
    pub(super) fn new(
        stages: pipelines::StageSet<Arc<StagePacket>>,
        caps: &nvn::GpuCaps,
        retained: Option<Arc<Structure>>,
    ) -> Self {
        let structure = retained
            .filter(|s| s.matches(&stages))
            .unwrap_or_else(|| Arc::new(Structure::new(&stages, caps)));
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
        let mut roots = [0; 8];
        for stage in stages.iter().flatten() {
            roots[stage.artifact.stage.native_index()] = stage.root;
            uses.extend_from_slice(&stage.uses);
            null_checks.extend_from_slice(&stage.null_checks);
            qualifiers.extend_from_slice(&stage.qualifiers);
        }
        Self {
            selector: structure.selector,
            stages,
            packet: ShaderPacket {
                null_checks: null_checks.into(),
                roots,
                uses: uses.into(),
                materials,
                qualifiers: qualifiers.into(),
            },
            layouts: structure.layouts.clone(),
            schema: structure.schema.clone(),
            structure,
        }
    }

    pub(super) fn matches(&self, stages: &pipelines::StageSet<Arc<StagePacket>>) -> bool {
        self.stages.iter().zip(stages).all(|(a, b)| match (a, b) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        })
    }
}
