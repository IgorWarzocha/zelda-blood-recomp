//! Canonical per-stage mappings: descriptor cardinalities live in draw data,
//! not a cross-stage VkPipelineLayout baked into native shader compilation.
pub(super) mod cache;
mod key;
mod recipe;
mod snapshot;
pub(super) mod view;
mod write;
use super::GraphicsPipeline;
use crate::{Error, gpu::descriptor_heap};
use ash::vk;
use std::{
    collections::{BTreeMap, hash_map::DefaultHasher},
    hash::{Hash, Hasher},
    sync::{Arc, Weak},
};

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub(super) struct Binding {
    pub global: u32,
    pub local: u32,
    pub kind: vk::DescriptorType,
}
#[derive(Clone)]
pub(in crate::gpu::game) struct Stage {
    pub stage: vk::ShaderStageFlags,
    pub words: Arc<[u32]>,
    pub(super) bindings: Vec<Binding>,
    pub push_offset: u32,
}
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub(super) struct StagePlan {
    pub push_offset: u32,
    pub bindings: Arc<[Binding]>,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub(in crate::gpu::game) struct Plan {
    stages: Arc<[StagePlan]>,
    push_base: u32,
    fingerprint: u64,
}

impl Hash for Plan {
    fn hash<H: Hasher>(&self, state: &mut H) {
        // The immutable layout was hashed at construction. Exact stage and
        // binding equality still disambiguates any fingerprint collision.
        self.fingerprint.hash(state);
    }
}

impl Default for Plan {
    fn default() -> Self {
        Self::from_parts(Arc::default(), 0)
    }
}

#[derive(Clone)]
pub(in crate::gpu::game) struct Bound {
    storage: Arc<snapshot::Storage>,
    resource: descriptor_heap::AddressRange,
    sampler: descriptor_heap::AddressRange,
    roots: [u64; 8],
    push_base: u32,
    root_count: usize,
}
/// A recipe cannot keep heap storage alive after the cache and real users retire.
pub(super) struct WeakBound {
    storage: Weak<snapshot::Storage>,
    resource: descriptor_heap::AddressRange,
    sampler: descriptor_heap::AddressRange,
    roots: [u64; 8],
    push_base: u32,
    root_count: usize,
}
impl Bound {
    pub(in crate::gpu::game::graphics) fn same_snapshot(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.storage, &other.storage)
    }

    pub(in crate::gpu::game) unsafe fn bind(
        &self,
        heap: &descriptor_heap::Heap,
        command: vk::CommandBuffer,
    ) {
        unsafe {
            heap.bind(
                command,
                self.resource,
                self.sampler,
                self.push_base,
                &self.roots[..self.root_count],
            );
        }
    }
}

pub(super) fn push_offset(stage: vk::ShaderStageFlags) -> Result<u32, Error> {
    match stage {
        vk::ShaderStageFlags::VERTEX => Ok(0),
        vk::ShaderStageFlags::FRAGMENT => Ok(8),
        vk::ShaderStageFlags::TASK_EXT => Ok(16),
        vk::ShaderStageFlags::MESH_EXT => Ok(24),
        _ => Err(Error::Unsupported),
    }
}
impl Stage {
    pub(in crate::gpu::game) fn mappings(
        &self,
        props: &descriptor_heap::Properties,
    ) -> Result<Vec<descriptor_heap::Mapping>, Error> {
        let offset = self.push_offset;
        self.bindings
            .iter()
            .map(|b| descriptor_heap::Mapping::indirect(b.local, b.kind, offset, props))
            .collect()
    }
}
impl Plan {
    fn from_parts(stages: Arc<[StagePlan]>, push_base: u32) -> Self {
        let mut hash = DefaultHasher::new();
        stages.hash(&mut hash);
        push_base.hash(&mut hash);
        Self {
            stages,
            push_base,
            fingerprint: hash.finish(),
        }
    }

    pub(in crate::gpu::game) fn new(stages: &[Stage]) -> Result<Self, Error> {
        Ok(Self::from_parts(
            stages
                .iter()
                .map(|stage| {
                    Ok(StagePlan {
                        push_offset: stage.push_offset,
                        bindings: stage.bindings.clone().into(),
                    })
                })
                .collect::<Result<Vec<_>, Error>>()?
                .into(),
            if stages
                .iter()
                .any(|s| s.push_offset >= super::super::native::NATIVE_HEAP_BASE)
            {
                super::super::native::NATIVE_HEAP_BASE
            } else {
                0
            },
        ))
    }
}

pub(super) fn stages(spec: &GraphicsPipeline<'_>) -> Result<Vec<Stage>, Error> {
    spec.stages
        .iter()
        .map(|stage| {
            canonical(
                stage.stage,
                stage.spirv,
                spec.bindings
                    .iter()
                    .filter(|b| b.stages.intersects(stage.stage))
                    .map(|b| (b.binding, b.kind)),
            )
        })
        .collect()
}

pub(in crate::gpu::game) fn native_stage(
    stage: vk::ShaderStageFlags,
    source: &[u32],
    declared: impl Iterator<Item = (u32, vk::DescriptorType)>,
) -> Result<Stage, Error> {
    let mut lowered = canonical(stage, source, declared)?;
    lowered.push_offset = super::super::native::NATIVE_HEAP_BASE
        + super::super::native::stage_index(stage)? as u32 * 8;
    Ok(lowered)
}

pub(super) fn canonical(
    stage: vk::ShaderStageFlags,
    source: &[u32],
    declared: impl Iterator<Item = (u32, vk::DescriptorType)>,
) -> Result<Stage, Error> {
    if source.len() < 5 || source[0] != 0x0723_0203 {
        return Err(Error::Shader);
    }
    let mut bindings = BTreeMap::new();
    for (binding, kind) in declared {
        if bindings.insert(binding, kind).is_some() {
            return Err(Error::Pipeline);
        }
    }
    let mut all = bindings
        .keys()
        .copied()
        .collect::<std::collections::BTreeSet<_>>();
    let mut at = 5;
    while at < source.len() {
        let n = (source[at] >> 16) as usize;
        if n == 0 || at + n > source.len() {
            return Err(Error::Shader);
        }
        if source[at] & 0xffff == 71 && n == 4 && source[at + 2] == 33 {
            all.insert(source[at + 3]);
        }
        at += n;
    }
    let local: BTreeMap<_, _> = all
        .into_iter()
        .enumerate()
        .map(|(i, global)| (global, i as u32))
        .collect();
    let mut words = source.to_vec();
    let mut at = 5;
    while at < words.len() {
        let n = (words[at] >> 16) as usize;
        if n == 0 || at + n > words.len() {
            return Err(Error::Shader);
        }
        if words[at] & 0xffff == 71 && n == 4 {
            match words[at + 2] {
                34 if words[at + 3] != 0 => return Err(Error::Unsupported),
                33 => {
                    // Optimizers may leave unused descriptor declarations in
                    // SPIR-V. All live ones must have a reflected mapping.
                    words[at + 3] = *local.get(&words[at + 3]).ok_or(Error::Missing)?;
                }
                _ => {}
            }
        }
        at += n;
    }
    Ok(Stage {
        stage,
        push_offset: match stage {
            vk::ShaderStageFlags::COMPUTE => 0,
            vk::ShaderStageFlags::TESSELLATION_CONTROL => 32,
            vk::ShaderStageFlags::TESSELLATION_EVALUATION => 40,
            vk::ShaderStageFlags::GEOMETRY => 48,
            _ => push_offset(stage)?,
        },
        words: words.into(),
        bindings: bindings
            .into_iter()
            .map(|(global, kind)| Binding {
                global,
                local: local[&global],
                kind,
            })
            .collect(),
    })
}
