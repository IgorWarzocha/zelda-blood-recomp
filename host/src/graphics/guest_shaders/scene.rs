//! Fork the known postprocess stages without touching their original roots.
use super::{banks::Bank, resident::StagePacket, roots, *};
use n::ScenePostprocessStage as Stage;
use nvn::{
    Descriptor, DescriptorMaterial, DescriptorValue, Device, PhysicalSlice, PhysicalUse,
    ShaderPacket, TextureView,
};
use std::collections::BTreeMap;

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
    driver: Option<Arc<[u8]>>,
    memory: Vec<n::MemorySpan>,
}

impl Original {
    pub fn retain(
        stage: Stage,
        banks: &Banks,
        root: n::RootState,
        memory: Vec<n::MemorySpan>,
    ) -> Box<Self> {
        let driver = match &banks.banks[0] {
            Bank::Bytes(bytes) => Some(bytes.dense()),
            _ => None,
        };
        Box::new(Self {
            stage,
            root,
            driver,
            memory,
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
        materials: &Arc<[DescriptorMaterial]>,
    ) -> Option<Arc<[DescriptorMaterial]>> {
        use nvn::abi as vk;
        let driver = self
            .driver
            .as_deref()
            .filter(|_| self.stage == Stage::Pack)?;
        let word = |at: usize| Some(u32::from_le_bytes(driver.get(at..at + 4)?.try_into().ok()?));
        let [material] = materials.as_ref() else {
            return None;
        };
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
        let qualified = material.with_storage_overwrite(output)?;
        Some(Arc::new([qualified]))
    }
}

pub(crate) struct ScenePatch<'a> {
    pub stage: Stage,
    /// Checked byte offsets in the original driver C0.
    pub words: &'a [(usize, u32)],
    pub spans: &'a [SceneSpan],
    pub images: &'a [SceneImage],
    pub groups: Option<[u32; 3]>,
    pub canonical_output: bool,
}

pub(crate) struct SceneSpan {
    pub token: u64,
    pub range: PhysicalSlice,
    pub access: u32,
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

    pub fn scene_driver(&self) -> Result<&[u8], BootFault> {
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
        let mut uses: Vec<_> = self
            .uses
            .iter()
            // C0 and the hint/span data can share the replaced root's lease.
            .map(|use_| PhysicalUse {
                range: use_.range.clone(),
                write: false,
                read_role: use_.read_role,
            })
            .collect();
        let materials = replace_images(self, &request)?;
        rewrite_memory(
            device,
            original,
            &request,
            driver.as_deref(),
            &mut root,
            &mut uses,
        )?;
        if self.indirect_driver.is_some()
            || (request.groups.is_none()
                && request.stage != Stage::Composite
                && uses_indirect_driver_header(original.stage))
        {
            return Err(fault(
                "native scene fork requires an invariant driver header",
            ));
        }
        if let Some(bytes) = driver {
            let slice = device.constant(&bytes).map_err(fault)?;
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
        uses.push(PhysicalUse {
            range: slice,
            write: false,
            read_role: nvn::PhysicalReadRole::Private,
        });
        Ok(ShaderPacket {
            diagnostic_sources: self.diagnostic_sources.clone(),
            null_checks: self.null_checks.clone(),
            roots,
            uses: uses.into(),
            materials,
            qualifiers: Default::default(),
        })
    }
}

fn overlay(original: &Original, request: &ScenePatch<'_>) -> Result<Option<Vec<u8>>, BootFault> {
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
    let mut driver = original
        .driver
        .as_deref()
        .ok_or_else(|| fault("native scene fork C0 missing"))?
        .to_vec();
    let mut used = std::collections::BTreeSet::new();
    for &(offset, word) in request.words {
        if offset < 16 || offset % 4 != 0 || !used.insert(offset) {
            return Err(fault("native scene C0 overlay offset"));
        }
        driver
            .get_mut(offset..offset.saturating_add(4))
            .ok_or_else(|| fault("native scene C0 overlay range"))?
            .copy_from_slice(&word.to_le_bytes());
    }
    if let Some(groups) = request.groups {
        driver[4..16].copy_from_slice(&roots::words(groups));
    }
    Ok(Some(driver))
}

fn expected_tokens(stage: Stage) -> &'static [(usize, u32)] {
    match stage {
        Stage::TileClassify => &[
            (0x110, n::ACCESS_WRITE),
            (0x120, n::ACCESS_READ | n::ACCESS_WRITE),
        ],
        Stage::TileResolve => &[(0x1c0, n::ACCESS_READ), (0x130, n::ACCESS_READ)],
        _ => &[],
    }
}

fn rewrite_memory(
    device: &Device,
    original: &Original,
    request: &ScenePatch<'_>,
    driver: Option<&[u8]>,
    root: &mut n::RootState,
    uses: &mut Vec<PhysicalUse>,
) -> Result<(), BootFault> {
    let expected = expected_tokens(request.stage);
    if expected.len() != request.spans.len() {
        return Err(fault("native scene private compaction span count"));
    }
    // The composite and neural sources may not gain a new global writer.
    if request.spans.is_empty()
        && original
            .memory
            .iter()
            .all(|span| span.access & n::ACCESS_WRITE == 0)
    {
        return Ok(());
    }
    root.hint_address = 0;
    root.hint_count = 0;
    let mut private = Vec::new();
    for &(offset, access) in expected {
        let bytes = driver
            .and_then(|bytes| bytes.get(offset..offset + 8))
            .ok_or_else(|| fault("native scene compaction token missing in new C0"))?;
        let token = u64::from_le_bytes(bytes.try_into().unwrap());
        let allocation = request
            .spans
            .iter()
            .find(|span| span.token == token && span.access == access)
            .ok_or_else(|| fault("native scene compaction token/access mismatch"))?;
        let size = allocation.range.size();
        let physical = allocation.range.address();
        if token < 0xff00_0000_0000_0000
            || token % 4 != 0
            || physical % 4 != 0
            || size == 0
            || size > u64::from(u32::MAX)
            || token.checked_add(size).is_none()
            || !allocation.range.is_private_data()
            || original
                .memory
                .iter()
                .chain(&private)
                .any(|span: &n::MemorySpan| overlap(token, size, span.guest, span.bytes))
            || uses
                .iter()
                .any(|use_| overlap(physical, size, use_.range.address(), use_.range.size()))
        {
            return Err(fault(
                "native scene compaction span is not disjoint private GPU data",
            ));
        }
        private.push(n::MemorySpan {
            guest: token,
            physical,
            bytes: size,
            access,
        });
        uses.push(PhysicalUse {
            range: allocation.range.clone(),
            write: access & n::ACCESS_WRITE != 0,
            read_role: nvn::PhysicalReadRole::Private,
        });
    }
    let mut spans: Vec<_> = original
        .memory
        .iter()
        .filter_map(|span| {
            (span.access & n::ACCESS_READ != 0).then_some(n::MemorySpan {
                access: n::ACCESS_READ,
                ..*span
            })
        })
        .collect();
    spans.extend(private);
    spans.sort_unstable_by_key(|span| span.guest);
    root.memory_count = u32::try_from(spans.len()).map_err(fault)?;
    root.memory_address = 0;
    if !spans.is_empty() {
        let slice = device.constant(&roots::span_bytes(&spans)).map_err(fault)?;
        root.memory_address = slice.address();
        uses.push(PhysicalUse {
            range: slice,
            write: false,
            read_role: nvn::PhysicalReadRole::Private,
        });
    }
    Ok(())
}

fn overlap(a: u64, a_size: u64, b: u64, b_size: u64) -> bool {
    a < b.saturating_add(b_size) && b < a.saturating_add(a_size)
}

fn replace_images(
    original: &StagePacket,
    request: &ScenePatch<'_>,
) -> Result<Arc<[DescriptorMaterial]>, BootFault> {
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
        original.materials.clone()
    } else {
        let material = original
            .materials
            .first()
            .ok_or_else(|| fault("native scene replacement has no original material"))?;
        Arc::new([material.with_replaced_descriptors(output).map_err(fault)?])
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
