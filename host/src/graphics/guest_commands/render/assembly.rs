//! Carry original stage owners and current operands directly into the draw.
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
        let mut material_owners = stages.iter().flatten().filter_map(|s| s.material.clone());
        let materials = std::array::from_fn(|_| material_owners.next());
        let null_checks = stages
            .iter()
            .flatten()
            .filter(|stage| !stage.null_checks.is_empty())
            .map(|stage| stage.null_checks.clone())
            .collect();
        let qualifiers = stages
            .iter()
            .flatten()
            .filter_map(|s| s.qualifier.clone())
            .collect();
        let sources = stages
            .iter()
            .flatten()
            .filter_map(|s| s.diagnostic_source.as_deref());
        let diagnostic_sources = sources.clone().next().map(|_| sources.copied().collect());
        let mut roots = [0; 8];
        let mut immutable_roots = Vec::new();
        let mut all_immutable = true;
        for stage in stages.iter().flatten() {
            let slot = stage.artifact.stage.native_index();
            roots[slot] = stage.root;
            immutable_roots.extend(
                stage
                    .immutable_root
                    .iter()
                    .cloned()
                    .map(|root| (slot as u8, root)),
            );
            all_immutable &= stage.immutable_root.is_some();
        }
        let uses = nvn::ShaderInputs::stages(stages.each_ref().map(|stage| {
            stage
                .as_ref()
                .map_or_else(Default::default, |s| s.uses.clone())
        }));
        Self {
            selector,
            stages,
            packet: ShaderPacket {
                diagnostic_sources,
                null_checks,
                roots,
                immutable_roots: if all_immutable {
                    immutable_roots.into()
                } else {
                    Arc::default()
                },
                uses,
                materials,
                qualifiers,
            },
            layouts,
            schema,
        }
    }
}
