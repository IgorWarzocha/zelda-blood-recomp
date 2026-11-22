//! Compile-time typed groups and their ordered live descriptor elements.
use super::pools::{Catalogues, CheckedView, Pools, ViewRequest};
use super::*;
use crate::graphics::guest_memory::DescriptorWitness;
use std::collections::{BTreeMap, BTreeSet};
mod directory_map;
mod rows;
pub(super) use directory_map::Directories;
use directory_map::{Block, DirectoryMap};
use rows::Rows;
pub(super) use rows::{CatalogueRows, PackedRows, RowPage, SamplerRows};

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
    pub fn group(mut self, kind: n::ImageKind) -> Self {
        if kind == n::ImageKind::Sampled && self.shape != n::ImageShape::Buffer {
            self.format = 0;
        }
        self
    }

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

pub(super) struct Group<V> {
    pub declaration: n::ImageBinding,
    pub elements: Rows<V>,
    class: ImageClass,
    pub null: bool,
}

pub(super) struct Descriptors<V> {
    pub images: Vec<Group<V>>,
    pub samplers: Option<(u32, Arc<SamplerRows>)>,
}

impl<V: Clone> Descriptors<V> {
    pub fn handle_words(
        source: &n::Source,
        analysis: &n::Analysis,
        banks: &Banks,
        launch: Launch,
        program: &n::ScalarProgram,
    ) -> Vec<Option<u32>> {
        let mut read_word = |bank, byte| banks.word(source, launch, bank, byte);
        analysis
            .images
            .iter()
            .map(|usage| match usage.handle {
                n::ImageHandle::Constant { bank, byte } => read_word(bank, byte),
                n::ImageHandle::Register { .. } => analysis
                    .image_handle_sources
                    .iter()
                    .find(|producer| producer.instruction == usage.instruction)
                    .and_then(|producer| match &producer.value {
                        n::ImageHandleValue::Scalar(term) => {
                            // Driver tables, source constants and pushed words
                            // already belong to this exact queued operation.
                            // Resolve their uniform expressions before expanding
                            // a register-derived handle to the whole directory.
                            term.eval_queued_uniform(&mut read_word).or_else(|| {
                                // A varying value needs the actual direct
                                // compute domain. Never invent one for graphics
                                // or read GPU-patched indirect driver words.
                                if let Launch::Compute(groups) = launch {
                                    program
                                        .evaluator(groups, analysis.program.local_size)
                                        .evaluate(term, &mut read_word)
                                        .and_then(|(min, max)| (min == max).then_some(min))
                                } else {
                                    None
                                }
                            })
                        }
                        n::ImageHandleValue::Loaded(_) => None,
                    }),
            })
            .collect()
    }
}

impl Descriptors<CheckedView> {
    pub fn select(
        analysis: &n::Analysis,
        words: &[Option<u32>],
        directory: &Pools<'_>,
        catalogues: &mut Catalogues,
        witnesses: &[Option<DescriptorWitness>; 2],
        null_supported: bool,
    ) -> Result<Self, BootFault> {
        let stage = analysis.program.stage;
        let mut result = Self {
            images: Vec::new(),
            samplers: None,
        };
        let mut sampler_ids = BTreeSet::new();
        let mut opaque_samplers = false;
        let mut null_sampler = false;
        let mut ordinary_sampler_zero = false;
        let mut ids = [None, None];
        let mut views = std::array::from_fn::<_, 3, _>(|_| HashMap::new());
        let texture_witness = witnesses[0].as_ref();
        for (&usage, &word) in analysis.images.iter().zip(words) {
            let request = ViewRequest::for_use(usage);
            if word.is_none()
                && usage.kind == n::ImageKind::Sampled
                && usage.access == n::ACCESS_READ
            {
                for wide in directory
                    .wide_sampled(catalogues, texture_witness, request)?
                    .iter()
                {
                    let Some(group) = result.group(stage, usage, wide.class, false)? else {
                        continue;
                    };
                    if group.elements.cover(&wide.rows, CheckedView::same) {
                        catalogues.lend(group.elements.len());
                    }
                    group.declaration.count = group.elements.len() as u32;
                    opaque_samplers |=
                        wide.class.shape != n::ImageShape::Buffer && consumes_sampler(usage);
                }
                continue;
            }
            let direct = word.map(|word| word & TIC_MASK);
            let kind = usize::from(usage.kind == n::ImageKind::Storage);
            let view_cache = &mut views[match request {
                ViewRequest::Sampled => 0,
                ViewRequest::SampledArray2D => 1,
                ViewRequest::Storage => 2,
            }];
            let selected = match &direct {
                Some(id) => std::slice::from_ref(id),
                None => {
                    if ids[kind].is_none() {
                        ids[kind] = Some(directory.image_ids(catalogues, texture_witness)?);
                    }
                    ids[kind].as_deref().unwrap()
                }
            };
            for &id in selected {
                let candidate = match view_cache.entry(id) {
                    std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
                    std::collections::hash_map::Entry::Vacant(entry) => {
                        entry.insert(directory.image(id, request)?)
                    }
                };
                let Some((class, view)) = candidate else {
                    if null_supported
                        && word == Some(0)
                        && usage.kind == n::ImageKind::Sampled
                        && let Some((class, view)) = directory.null_sample(usage)?
                        && result.add(stage, usage, id, class, &view, true)?
                        && consumes_sampler(usage)
                    {
                        sampler_ids.insert(0);
                        null_sampler = true;
                    }
                    continue;
                };
                if !result.add(stage, usage, id, *class, view, false)? {
                    continue;
                }
                if class.shape != n::ImageShape::Buffer && consumes_sampler(usage) {
                    if let Some(word) = word {
                        sampler_ids.insert(word >> 20);
                        ordinary_sampler_zero |= word >> 20 == 0;
                    } else {
                        opaque_samplers = true;
                    }
                }
            }
        }
        let samplers = if opaque_samplers {
            // In this route all valid explicitly named samplers are already
            // in the directory. An unregistered ID never adds a null sampler.
            directory.wide_samplers(catalogues, witnesses[1].as_ref())?
        } else {
            let mut entries = BTreeMap::new();
            let mut modes = Vec::new();
            for id in sampler_ids {
                let params = match directory.sampler(id)? {
                    Some(p) => p,
                    None if id == 0 && null_sampler && !ordinary_sampler_zero => {
                        // A real VkSampler is required but a null image cannot observe it.
                        let mut p = [0u8; 44];
                        p[2..5].fill(7);
                        p[6] = 1;
                        p
                    }
                    None => continue,
                };
                modes.push(SamplerRows::modes(id, &params)?);
                entries.insert(id, params);
            }
            (!entries.is_empty()).then(|| Arc::new(SamplerRows::direct(entries, modes)))
        };
        result.samplers = samplers
            .filter(|rows| !rows.entries.is_empty())
            .map(|rows| {
                (
                    stage.native_index() as u32 * n::IMAGE_BINDING_STRIDE + 255,
                    rows,
                )
            });
        Ok(result)
    }
}

impl<V: Clone> Descriptors<V> {
    fn add(
        &mut self,
        stage: n::Stage,
        usage: n::ImageUse,
        id: u32,
        class: ImageClass,
        view: &V,
        null: bool,
    ) -> Result<bool, BootFault> {
        let Some(group) = self.group(stage, usage, class, null)? else {
            return Ok(false);
        };
        group.elements.insert(id, usage.access, view);
        group.declaration.count = group.elements.len() as u32;
        Ok(true)
    }

    fn group(
        &mut self,
        stage: n::Stage,
        usage: n::ImageUse,
        class: ImageClass,
        null: bool,
    ) -> Result<Option<&mut Group<V>>, BootFault> {
        if !class.matches(usage) {
            return Ok(None);
        }
        let format = class.format;
        let class = class.group(usage.kind);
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
            return Ok(None);
        }
        let group = if let Some(i) = self
            .images
            .iter()
            .position(|g| g.null == null && g.class == class && g.declaration.kind == spec.kind)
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
                null,
                elements: Rows::narrow(),
                class,
            });
            self.images.last_mut().unwrap()
        };
        if group.declaration.instructions.last() != Some(&usage.instruction) {
            group.declaration.instructions.push(usage.instruction);
        }
        group.declaration.access |= usage.access;
        Ok(Some(group))
    }

    pub fn specialize(&self, spec: &mut n::Specialization) {
        spec.images = self.images.iter().map(|g| g.declaration.clone()).collect();
        spec.samplers = self
            .samplers
            .iter()
            .map(|(binding, rows)| n::SamplerBinding {
                binding: *binding,
                count: rows.entries.len() as u32,
                address_modes: rows.modes.clone(),
            })
            .collect();
    }

    pub fn directory_map(&self, runtime: bool) -> Result<(usize, DirectoryMap), BootFault> {
        let mut blocks = Vec::new();
        let mut headers = 0;
        if runtime {
            // Groups are assigned bindings in insertion order; the sampler
            // follows every image. Both the header and the entries use it.
            headers = self.images.len() + usize::from(self.samplers.is_some());
            let counts = self
                .images
                .iter()
                .map(|g| (g.declaration.binding, g.declaration.count))
                .chain(
                    self.samplers
                        .iter()
                        .map(|(binding, rows)| (*binding, rows.entries.len() as u32)),
                );
            let total = counts
                .clone()
                .try_fold(headers as u32, |n, (_, count)| n.checked_add(count))
                .ok_or_else(|| fault("NVN image directory overflow"))?;
            let mut first = headers as u32;
            let mut words = Vec::with_capacity(headers * 16);
            for (binding, count) in counts {
                let end = first + count;
                words.extend(
                    n::ImageMapGroup {
                        binding,
                        first,
                        end,
                        total,
                    }
                    .words()
                    .into_iter()
                    .flat_map(u32::to_le_bytes),
                );
                first = end;
            }
            blocks.push(Block::Inline(words));
        }
        for group in &self.images {
            blocks.push(group.elements.block(group.declaration.binding));
        }
        if let Some((binding, samplers)) = &self.samplers {
            blocks.push(samplers.block(*binding));
        }
        Ok((headers, DirectoryMap::new(blocks)))
    }
}
