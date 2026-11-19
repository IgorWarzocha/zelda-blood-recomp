//! Compile-time typed groups and their ordered live descriptor elements.
use super::*;
use std::collections::{BTreeMap, BTreeSet};

const TIC_MASK: u32 = (1 << 20) - 1;

pub(super) fn consumes_sampler(usage: n::ImageUse) -> bool {
    usage.kind == n::ImageKind::Sampled
        && !matches!(usage.opcode, 0xb66 | 0xf66 | 0x367 | 0xb6f | 0x370)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct ImageClass {
    pub shape: n::ImageShape,
    pub component: n::Scalar,
    pub arrayed: bool,
    pub multisampled: bool,
    pub depth: bool,
    pub format: u32,
    pub texel_swizzle: [u8; 4],
}

impl ImageClass {
    fn matches(self, usage: n::ImageUse) -> bool {
        use n::ImageShape::*;
        let Some(dim) = usage.dimension_hint() else {
            return true;
        };
        if usage.kind == n::ImageKind::Storage {
            return matches!(
                (dim, self.shape, self.arrayed),
                (0, Buffer, false)
                    | (1, D1, false)
                    | (3, D2, false)
                    | (4, D2, true)
                    | (5, D3, false)
            );
        }
        if matches!(usage.opcode, 0xb66 | 0xf66 | 0x367) && dim == 0 {
            return !self.arrayed && matches!(self.shape, D1 | Buffer);
        }
        matches!(
            (dim, self.shape, self.arrayed),
            (0, D1, false)
                | (1, D2, false)
                | (2, D3, false)
                | (3, Cube, false)
                | (4, D1, true)
                | (5, D2, true)
                | (6, Buffer, false)
                | (7, Cube, true)
        )
    }
}

pub(super) trait Directory {
    type View: Clone;
    fn image(
        &self,
        id: u32,
        kind: n::ImageKind,
    ) -> Result<Option<(ImageClass, Self::View)>, BootFault>;
    fn image_ids(&self, kind: n::ImageKind) -> Result<Vec<u32>, BootFault>;
    fn sampler(&self, id: u32) -> Result<Option<[u8; 44]>, BootFault>;
    fn sampler_ids(&self) -> Result<Vec<u32>, BootFault>;
}

pub(super) struct Group<V> {
    pub declaration: n::ImageBinding,
    pub elements: BTreeMap<u32, (V, u32)>,
    class: ImageClass,
}

pub(super) struct Descriptors<V> {
    pub images: Vec<Group<V>>,
    pub samplers: Option<(n::SamplerBinding, BTreeMap<u32, [u8; 44]>)>,
}

impl<V: Clone> Descriptors<V> {
    pub fn select<D: Directory<View = V>>(
        source: &n::Source,
        analysis: &n::Analysis,
        banks: &Banks,
        launch: Launch,
        directory: &D,
    ) -> Result<Self, BootFault> {
        let stage = analysis.program.stage;
        let mut result = Self {
            images: Vec::new(),
            samplers: None,
        };
        let mut sampler_ids = BTreeSet::new();
        let mut opaque_samplers = false;
        let mut ids = [None, None];
        let mut views = [HashMap::new(), HashMap::new()];
        let mut read_word = |bank, byte| match launch {
            Launch::ComputeIndirect if bank == 0 && (4..16).contains(&byte) => None,
            _ => banks.word(source, bank, byte),
        };
        for &usage in &analysis.images {
            let word = match usage.handle {
                n::ImageHandle::Constant { bank, byte } => read_word(bank, byte),
                n::ImageHandle::Register { .. } => analysis
                    .image_handle_sources
                    .iter()
                    .find(|producer| producer.instruction == usage.instruction)
                    .and_then(|producer| match &producer.value {
                        n::ImageHandleValue::Scalar(term) => {
                            // The direct compute invocation domain is authoritative;
                            // for varying graphics/indirect values retain the whole directory.
                            if let Launch::Compute(groups) = launch {
                                term.eval(&mut read_word, groups, analysis.program.local_size)
                                    .and_then(|(min, max)| (min == max).then_some(min))
                            } else {
                                term.as_constant()
                            }
                        }
                        n::ImageHandleValue::Loaded(_) => None,
                    }),
            };
            let direct = word.map(|word| word & TIC_MASK);
            let kind = usize::from(usage.kind == n::ImageKind::Storage);
            let selected = match &direct {
                Some(id) => std::slice::from_ref(id),
                None => {
                    if ids[kind].is_none() {
                        ids[kind] = Some(directory.image_ids(usage.kind)?);
                    }
                    ids[kind].as_deref().unwrap()
                }
            };
            for &id in selected {
                let candidate = match views[kind].entry(id) {
                    std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
                    std::collections::hash_map::Entry::Vacant(entry) => {
                        entry.insert(directory.image(id, usage.kind)?)
                    }
                };
                let Some((class, view)) = candidate else {
                    continue;
                };
                if !result.add(stage, usage, id, *class, view)? {
                    continue;
                }
                if class.shape != n::ImageShape::Buffer && consumes_sampler(usage) {
                    if let Some(word) = word {
                        sampler_ids.insert(word >> 20);
                    } else {
                        opaque_samplers = true;
                    }
                }
            }
        }
        if opaque_samplers {
            sampler_ids.extend(directory.sampler_ids()?);
        }
        let mut elements = BTreeMap::new();
        let mut address_modes = Vec::new();
        for id in sampler_ids {
            let Some(params) = directory.sampler(id)? else {
                continue;
            };
            let modes = [params[2], params[3], params[4]];
            if modes.iter().any(|&mode| mode > 7) {
                return Err(fault(format!(
                    "invalid NVN sampler {id} wrap modes {modes:?}"
                )));
            }
            elements.insert(id, params);
            address_modes.push(modes);
        }
        if !elements.is_empty() {
            result.samplers = Some((
                n::SamplerBinding {
                    binding: stage.native_index() as u32 * n::IMAGE_BINDING_STRIDE + 255,
                    count: elements.len() as u32,
                    address_modes,
                },
                elements,
            ));
        }
        Ok(result)
    }

    fn add(
        &mut self,
        stage: n::Stage,
        usage: n::ImageUse,
        id: u32,
        mut class: ImageClass,
        view: &V,
    ) -> Result<bool, BootFault> {
        if !class.matches(usage) {
            return Ok(false);
        }
        let format = class.format;
        if usage.kind == n::ImageKind::Sampled && class.shape != n::ImageShape::Buffer {
            // Ordinary sampled OpTypeImage carries no declared storage format.
            class.format = 0;
        }
        let mut spec = n::ImageBinding {
            binding: 0,
            count: 0,
            kind: usage.kind,
            shape: class.shape,
            component: class.component,
            arrayed: class.arrayed,
            multisampled: class.multisampled,
            depth: class.depth,
            format,
            access: 0,
            instructions: Vec::new(),
            texel_swizzle: class.texel_swizzle,
        };
        if !usage.accepts_binding(&spec) {
            return Ok(false);
        }
        let group = if let Some(i) = self
            .images
            .iter()
            .position(|g| g.class == class && g.declaration.kind == spec.kind)
        {
            &mut self.images[i]
        } else {
            if self.images.len() >= 255 {
                return Err(fault(
                    "NVN native image declarations exhaust stage binding namespace",
                ));
            }
            spec.binding =
                stage.native_index() as u32 * n::IMAGE_BINDING_STRIDE + self.images.len() as u32;
            self.images.push(Group {
                declaration: spec,
                elements: BTreeMap::new(),
                class,
            });
            self.images.last_mut().unwrap()
        };
        if group.declaration.instructions.last() != Some(&usage.instruction) {
            group.declaration.instructions.push(usage.instruction);
        }
        group
            .elements
            .entry(id)
            .and_modify(|(_, access)| *access |= usage.access)
            .or_insert_with(|| (view.clone(), usage.access));
        group.declaration.access |= usage.access;
        group.declaration.count = group.elements.len() as u32;
        Ok(true)
    }

    pub fn specialize(&self, spec: &mut n::Specialization) {
        spec.runtime_sampled_images = false;
        spec.images = self.images.iter().map(|g| g.declaration.clone()).collect();
        spec.samplers = self.samplers.iter().map(|(decl, _)| decl.clone()).collect();
    }

    pub fn map(&self) -> impl Iterator<Item = n::ImageMapEntry> + '_ {
        self.images
            .iter()
            .flat_map(|group| {
                group
                    .elements
                    .keys()
                    .enumerate()
                    .map(|(i, &guest_handle)| n::ImageMapEntry {
                        guest_handle,
                        binding: group.declaration.binding,
                        element: i as u32,
                        sampler_policy: 0,
                    })
            })
            .chain(self.samplers.iter().flat_map(|(decl, entries)| {
                entries
                    .keys()
                    .enumerate()
                    .map(|(i, &guest_handle)| n::ImageMapEntry {
                        guest_handle,
                        binding: decl.binding,
                        element: i as u32,
                        sampler_policy: n::SamplerBinding::encode_policy(decl.address_modes[i]),
                    })
            }))
    }
}
