//! Fork the known postprocess stages without touching their original roots.
use super::{banks::Bank, resident::StagePacket, roots, *};
use n::ScenePostprocessStage as Stage;
use nvn::{
    Descriptor, DescriptorMaterial, DescriptorValue, Device, PhysicalSlice, PhysicalUse,
    ShaderPacket, TextureView,
};
use std::collections::BTreeMap;
mod compaction;
pub(crate) use compaction::SceneCompaction;

pub(super) const ORIGIN_SOURCE: u64 = 0x2407_c9a1_4d62_a1d6;

/// Only the authenticated TileResolve source omits this mirror. Its literal
/// C0 reads begin at +0x20 (PC +0x2040); it has no indexed CBUF reads. Its
/// only launch coordinates are local X and group X, supplied by the dispatch.
pub(super) fn uses_indirect_driver_header(stage: Stage) -> bool {
    stage != Stage::TileResolve
}

pub(super) struct Original {
    stage: Stage,
    root: n::RootState,
    driver: Option<Arc<nvn::constant_input::Inputs>>,
    driver_use: Option<usize>,
    global_uses: std::ops::Range<usize>,
}

impl Original {
    pub fn retain(
        stage: Stage,
        banks: &Banks,
        root: n::RootState,
        driver_use: Option<usize>,
        global_uses: std::ops::Range<usize>,
    ) -> Box<Self> {
        let driver = match &banks.banks[0] {
            Bank::Private(inputs) => Some(inputs.clone()),
            _ => None,
        };
        Box::new(Self {
            stage,
            root,
            driver,
            driver_use,
            global_uses,
        })
    }

    /// The exact packed-RGB9E5 original has no image fetch from its writer.
    /// PC 0x30..0x70 forms x=(lane&7)+16*groupX, x+8, and
    /// y=(lane>>3)+16*groupY. The two stores (0xb60, 0xbd0) are
    /// bounded against C0+0x68/0x6c and shifted by +0x70/+0x74.
    /// Qualify complete tiles only: no edge dispatch, indirect geometry,
    /// shifted output, multi-view writer, or unresolved material access.
    pub(super) fn pack_overwrites(
        &self,
        material: &DescriptorMaterial,
    ) -> Option<DescriptorMaterial> {
        use nvn::abi as vk;
        let driver = self
            .driver
            .as_deref()
            .filter(|_| self.stage == Stage::Pack)?;
        let word = |at| driver.word(at);
        let mut writers = material.descriptors().iter().filter(|desc| desc.write);
        let DescriptorValue::Texture(output) = &writers.next()?.value else {
            return None;
        };
        if writers.next().is_some() || output.info().format != vk::Format::R32_UINT {
            return None;
        }
        let [w, h] = nvn::scene::whole_2d_extent(output).ok()?;
        if w == 0
            || h == 0
            || w > 65535
            || h > 65535
            || w % 16 != 0
            || h % 16 != 0
            || [word(4)?, word(8)?, word(12)?] != [w / 16, h / 16, 1]
            || [
                word(0x60)?,
                word(0x64)?,
                word(0x68)?,
                word(0x6c)?,
                word(0x70)?,
                word(0x74)?,
            ] != [0, 0, w - 1, h - 1, 0, 0]
        {
            return None;
        }
        material.with_storage_overwrite(output)
    }
}

pub(crate) struct ScenePatch<'a> {
    pub stage: Stage,
    /// Checked byte offsets in the original driver C0.
    pub words: &'a [(usize, u32)],
    pub compaction: Option<&'a SceneCompaction>,
    pub images: &'a [SceneImage],
    pub groups: Option<[u32; 3]>,
    pub canonical_output: bool,
}

pub(crate) struct SceneImage {
    pub binding: u32,
    pub element: u32,
    pub view: TextureView,
}

impl StagePacket {
    pub fn scene_origin_reader(&self) -> bool {
        self.scene_origin_reader
    }

    pub fn scene_stage(&self) -> Option<Stage> {
        self.scene.as_ref().map(|scene| scene.stage)
    }

    pub fn scene_driver(&self) -> Result<&nvn::constant_input::Inputs, BootFault> {
        self.scene
            .as_ref()
            .and_then(|scene| scene.driver.as_deref())
            .ok_or_else(|| fault("NVN scene stage has no original C0 owner"))
    }

    pub fn fork_scene(
        &self,
        device: &Device,
        request: ScenePatch<'_>,
    ) -> Result<ShaderPacket, BootFault> {
        let original = self
            .scene
            .as_ref()
            .filter(|scene| scene.stage == request.stage)
            .ok_or_else(|| fault("native scene fork source identity"))?;
        let mut root = original.root.clone();
        let driver = overlay(original, &request)?;
        let mut pointers = None;
        // The checked originals have these complete global call sites:
        // Classify: two atomics (C0+120) and four STGs (C0+110);
        // Resolve: two loads (C0+130/+1c0). Both roots are replaced.
        // Pack has no global sites; Neural still reads its weight table.
        let replaces_globals = matches!(
            request.stage,
            Stage::TileClassify | Stage::TileResolve | Stage::Pack
        );
        let inputs = self
            .uses
            .len()
            .checked_sub(1)
            .ok_or_else(|| fault("native scene source root has no physical lease"))?;
        let skipped = if replaces_globals {
            original.global_uses.clone()
        } else {
            inputs..inputs
        };
        assert!(skipped.start <= skipped.end && skipped.end <= inputs);
        let mut uses = Vec::with_capacity(inputs - skipped.len() + 5);
        for (index, use_) in self.uses.iter().take(inputs).enumerate() {
            if skipped.contains(&index) || driver.is_some() && original.driver_use == Some(index) {
                continue;
            }
            if use_.write {
                return Err(fault(
                    "native scene fork retains an unqualified original writer",
                ));
            }
            uses.push(use_.clone());
        }
        let material = replace_images(self, &request)?;
        match (request.stage, request.compaction) {
            (Stage::TileClassify | Stage::TileResolve, Some(compaction)) => {
                pointers = Some(
                    compaction.bind(
                        request.stage,
                        driver
                            .ok_or_else(|| fault("FSR compaction has no private C0"))?
                            .len(),
                        &mut root,
                        &mut uses,
                    )?,
                );
            }
            (Stage::Pack, None) => {
                root.memory_address = 0;
                root.memory_count = 0;
                root.hint_address = 0;
                root.hint_count = 0;
            }
            (Stage::Composite | Stage::Neural, None) => {}
            _ => return Err(fault("private compaction stage contract changed")),
        }
        if self.indirect_driver.is_some()
            || (request.groups.is_none()
                && request.stage != Stage::Composite
                && uses_indirect_driver_header(original.stage))
        {
            return Err(fault(
                "native scene fork requires an invariant driver header",
            ));
        }
        if let Some(inputs) = driver {
            let slice = device
                .preparation()
                .patched_shader_bank(inputs, |bytes| {
                    for &(at, word) in request.words {
                        bytes[at..at + 4].copy_from_slice(&word.to_le_bytes());
                    }
                    if let Some(groups) = request.groups {
                        for (dst, group) in bytes[4..16].chunks_exact_mut(4).zip(groups) {
                            dst.copy_from_slice(&group.to_le_bytes());
                        }
                    }
                    for (at, pointer) in pointers.into_iter().flatten() {
                        bytes[at..at + 8].copy_from_slice(&pointer.to_le_bytes());
                    }
                })
                .map_err(fault)?;
            root.constants[0].address = slice.address();
            uses.push(PhysicalUse {
                range: slice,
                write: false,
                read_role: nvn::PhysicalReadRole::Private,
            });
        }
        let slice = device
            .constant(&roots::words(root.words()))
            .map_err(fault)?;
        let mut roots = [0; n::STAGE_COUNT];
        roots[self.artifact.stage.native_index()] = slice.address();
        let mut materials = [const { None }; 8];
        materials[0] = material;
        uses.push(PhysicalUse {
            range: slice,
            write: false,
            read_role: nvn::PhysicalReadRole::Private,
        });
        Ok(ShaderPacket {
            diagnostic_sources: self
                .diagnostic_source
                .as_ref()
                .map(|source| Arc::from([**source])),
            null_checks: (!self.null_checks.is_empty())
                .then(|| self.null_checks.clone())
                .into_iter()
                .collect(),
            roots,
            immutable_roots: Default::default(),
            uses: uses.into(),
            materials,
            qualifiers: Default::default(),
        })
    }
}

fn overlay<'a>(
    original: &'a Original,
    request: &ScenePatch<'_>,
) -> Result<Option<&'a nvn::constant_input::Inputs>, BootFault> {
    match request.stage {
        Stage::Composite if request.words.is_empty() && request.groups.is_none() => {
            return Ok(None);
        }
        Stage::Composite => return Err(fault("fragment composite C0 must remain original")),
        Stage::TileResolve if request.groups.is_none() => {}
        Stage::TileResolve => return Err(fault("tile resolve must use actual indirect groups")),
        _ if request.groups.is_some_and(|groups| !groups.contains(&0)) => {}
        _ => return Err(fault("native scene fork lacks a direct dispatch domain")),
    }
    let inputs = original
        .driver
        .as_deref()
        .ok_or_else(|| fault("native scene fork C0 missing"))?;
    let mut used = std::collections::BTreeSet::new();
    for &(offset, _) in request.words {
        if offset < 16 || offset % 4 != 0 || !used.insert(offset) {
            return Err(fault("native scene C0 overlay offset"));
        }
        if offset.saturating_add(4) > inputs.len() {
            return Err(fault("native scene C0 overlay range"));
        }
    }
    Ok(Some(inputs))
}

fn replace_images(
    original: &StagePacket,
    request: &ScenePatch<'_>,
) -> Result<Option<DescriptorMaterial>, BootFault> {
    let mut replacements = BTreeMap::new();
    for image in request.images {
        if replacements
            .insert((image.binding, image.element), &image.view)
            .is_some()
        {
            return Err(fault("duplicate native scene descriptor replacement"));
        }
    }
    let writers = original
        .descriptors()
        .iter()
        .filter(|desc| desc.write)
        .count();
    if request.canonical_output
        && (request.stage != Stage::Neural
            || writers != 1
            || original.artifact.interface.global_access & n::ACCESS_WRITE != 0)
    {
        return Err(fault(
            "native scene canonical writer is not qualified Neural",
        ));
    }
    if request.stage != Stage::Composite && writers != 1 {
        return Err(fault("native scene compute does not have one exact writer"));
    }
    let identities: std::collections::BTreeSet<_> = original
        .descriptors()
        .iter()
        .filter_map(|d| match &d.value {
            DescriptorValue::Texture(view) => Some(view.surface().identity()),
            _ => None,
        })
        .collect();
    let mut output = Vec::with_capacity(original.descriptors().len());
    for descriptor in original.descriptors() {
        let Some(replacement) = replacements.remove(&(descriptor.binding, descriptor.element))
        else {
            if descriptor.write && !request.canonical_output {
                return Err(fault("native scene fork leaves an original image writable"));
            }
            output.push(descriptor.clone());
            continue;
        };
        let DescriptorValue::Texture(view) = &descriptor.value else {
            return Err(fault(
                "native scene descriptor replacement is not a separate image",
            ));
        };
        if (descriptor.write
            && (request.canonical_output || identities.contains(&replacement.surface().identity())))
            || !compatible(view, replacement)
        {
            return Err(fault(
                "native scene replacement image authority or view class",
            ));
        }
        output.push(Descriptor {
            value: DescriptorValue::Texture(replacement.clone()),
            ..descriptor.clone()
        });
    }
    if !replacements.is_empty() {
        return Err(fault(
            "native scene descriptor replacement has no original slot",
        ));
    }
    Ok(if request.images.is_empty() {
        original.material.clone()
    } else {
        let material = original
            .material
            .as_ref()
            .ok_or_else(|| fault("native scene replacement has no original material"))?;
        Some(material.with_replaced_descriptors(output).map_err(fault)?)
    })
}

fn compatible(old: &TextureView, new: &TextureView) -> bool {
    let (old, new) = (old.info(), new.info());
    old.format == new.format
        && old.kind == new.kind
        && old.aspects == new.aspects
        && old.levels == new.levels
        && old.layers == new.layers
        && old.swizzle == new.swizzle
        && new.usage.contains(old.usage)
}

/// Scene companions keep their existing draw-boundary path. This only decides
/// when to drain a preparation batch; it never selects or enables a draw.
pub(in crate::graphics) fn scene_boundary(
    source: Option<&Arc<n::Source>>,
) -> Result<bool, BootFault> {
    let Some(source) = source else {
        return Ok(false);
    };
    Ok(source.scene_postprocess_stage().map_err(fault)?.is_some()
        || source.original_identity().map_err(fault)? == ORIGIN_SOURCE)
}
