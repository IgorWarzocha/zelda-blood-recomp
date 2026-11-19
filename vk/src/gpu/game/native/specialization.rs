//! Immutable, stage-local driver constants. The caller owns semantic keys.
use crate::Error;
use ash::vk;
use std::sync::Arc;

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct NativeStageSpecialization {
    pub stage: vk::ShaderStageFlags,
    pub constants: Arc<[(u32, u32)]>,
}

pub(in crate::gpu::game) struct StageSpecialization {
    entries: Vec<vk::SpecializationMapEntry>,
    data: Vec<u8>,
}

impl StageSpecialization {
    pub(in crate::gpu::game) fn new(
        stage: vk::ShaderStageFlags,
        supplied: &[NativeStageSpecialization],
        common: impl IntoIterator<Item = (u32, u32)>,
    ) -> Result<Self, Error> {
        if supplied.len() > 8
            || supplied
                .iter()
                .any(|s| s.stage.as_raw().count_ones() != 1 || s.constants.len() > 64)
            || supplied
                .iter()
                .enumerate()
                .any(|(i, s)| supplied[..i].iter().any(|p| p.stage == s.stage))
        {
            return Err(Error::Pipeline);
        }
        let mut values: Vec<_> = common.into_iter().collect();
        if let Some(s) = supplied.iter().find(|s| s.stage == stage) {
            values.extend_from_slice(&s.constants);
        }
        values.sort_unstable_by_key(|v| v.0);
        if values.len() > 80 || values.windows(2).any(|v| v[0].0 == v[1].0) {
            return Err(Error::Pipeline);
        }
        Ok(Self::from_constants(&values))
    }

    pub(in crate::gpu::game) fn from_constants(values: &[(u32, u32)]) -> Self {
        let entries = values
            .iter()
            .enumerate()
            .map(|(i, &(constant_id, _))| vk::SpecializationMapEntry {
                constant_id,
                offset: (i * 4) as u32,
                size: 4,
            })
            .collect();
        let data = values
            .iter()
            .flat_map(|&(_, value)| value.to_ne_bytes())
            .collect();
        Self { entries, data }
    }

    pub(in crate::gpu::game) fn info(&self) -> vk::SpecializationInfo<'_> {
        vk::SpecializationInfo::default()
            .map_entries(&self.entries)
            .data(&self.data)
    }
}
