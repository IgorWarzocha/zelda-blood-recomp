//! Typed groups own descriptor cardinality and exact handle membership.
use super::*;

#[derive(Default)]
pub(in crate::native::replay::native_shader) struct Plan {
    pub(in crate::native::replay::native_shader) specializations: Vec<n::ImageBinding>,
    pub(in crate::native::replay::native_shader) samplers: Vec<n::SamplerBinding>,
    pub(in crate::native::replay::native_shader) declarations: Arc<[g::DescriptorBinding]>,
    pub(super) entries: Vec<Vec<(u32, Option<AttachedTexture>)>>,
    handles: Vec<std::collections::HashSet<u32>>,
    pub(super) sampler_entries: Vec<(u32, Option<[u8; 44]>)>,
    pub(super) dependencies: dependencies::Dependencies,
}

impl Plan {
    pub(super) fn finish(&mut self, runtime: &Runtime, stage: n::Stage) -> Result<(), Error> {
        self.dependencies.finish(runtime)?;
        self.declarations =
            resources::declarations(stage, &self.specializations, &self.samplers).into();
        // Membership is a construction concern. Immutable readers retain the
        // exact ordered entries and counts, not another copy of every handle.
        self.handles = Vec::new();
        Ok(())
    }

    pub(super) fn add(
        &mut self,
        stage: n::Stage,
        mut spec: n::ImageBinding,
        handle: u32,
        attached: Option<AttachedTexture>,
    ) -> Result<(), Error> {
        let compatible = |other: &n::ImageBinding| {
            other.kind == spec.kind
                && other.shape == spec.shape
                && other.component == spec.component
                && other.arrayed == spec.arrayed
                && other.multisampled == spec.multisampled
                && other.depth == spec.depth
                && (!(spec.kind == n::ImageKind::Storage || spec.shape == n::ImageShape::Buffer)
                    || other.format == spec.format)
                && other.texel_swizzle == spec.texel_swizzle
        };
        let index = if let Some(index) = self.specializations.iter().position(compatible) {
            index
        } else {
            if self.specializations.len() >= 255 {
                return Err(Error::Unsupported(
                    "native typed image bindings exceed per-stage binding namespace".into(),
                ));
            }
            spec.binding = stage.native_index() as u32 * n::IMAGE_BINDING_STRIDE
                + self.specializations.len() as u32;
            self.specializations.push(spec.clone());
            self.entries.push(Vec::new());
            self.handles.push(Default::default());
            self.specializations.len() - 1
        };
        let group = &mut self.specializations[index];
        group.access |= spec.access;
        for instruction in spec.instructions {
            if !group.instructions.contains(&instruction) {
                group.instructions.push(instruction);
            }
        }
        if self.handles[index].insert(handle) {
            self.entries[index].push((handle, attached));
            group.count = u32::try_from(self.entries[index].len()).map_err(|_| Error::Argument)?;
        }
        Ok(())
    }
}
