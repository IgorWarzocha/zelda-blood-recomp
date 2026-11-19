//! Typed groups own descriptor cardinality and exact handle membership.
use super::*;
use std::collections::{HashMap, hash_map};

pub(super) struct Entry {
    pub handle: u32,
    pub attached: Option<AttachedTexture>,
    /// Union of the instructions admitting this handle, not its entire type group.
    pub access: u32,
    // Candidate provenance only: bit 0 known, bit 1 opaque directory.
    pub origins: u8,
}

static HOLE: Entry = Entry {
    handle: u32::MAX,
    attached: None,
    access: 0,
    origins: 0,
};

#[derive(Default)]
pub(in crate::native::replay::native_shader) struct Plan {
    pub(super) bindings: std::sync::Mutex<g::ImageBindings>,
    pub(super) retained: std::sync::Mutex<Option<crate::native::replay::textures::SourceReceipt>>,
    pub(super) retain_sampled: bool,
    pub(super) abi: &'static str,
    pub(in crate::native::replay::native_shader) specializations: Vec<n::ImageBinding>,
    pub(in crate::native::replay::native_shader) samplers: Vec<n::SamplerBinding>,
    pub(in crate::native::replay::native_shader) declarations: Arc<[g::DescriptorBinding]>,
    pub(in crate::native::replay::native_shader) runtime_sampled_images: bool,
    pub(super) entries: Vec<Vec<Entry>>,
    handles: Vec<HashMap<u32, usize>>,
    pub(super) sampler_entries: Vec<(u32, Option<[u8; 44]>)>,
    pub(super) map: Vec<n::ImageMapEntry>,
    pub(super) groups: Vec<n::ImageMapGroup>,
    pub(super) dependencies: dependencies::Dependencies,
    pub(super) schedule: schedule::Schedule,
    pub(super) sampled: Option<generic::Sampled>,
}

impl Plan {
    pub(in crate::native::replay::native_shader) fn specializations(&self) -> &[n::ImageBinding] {
        self.sampled
            .as_ref()
            .map_or(self.specializations.as_slice(), |live| {
                live.shape.images.as_slice()
            })
    }

    pub(in crate::native::replay::native_shader) fn samplers(&self) -> &[n::SamplerBinding] {
        self.sampled
            .as_ref()
            .map_or(self.samplers.as_slice(), |live| {
                std::slice::from_ref(&live.shape.sampler)
            })
    }

    pub(super) fn image_entries(&self, group: usize) -> &[Entry] {
        match &self.sampled {
            Some(live) if live.group == group => std::slice::from_ref(&live.entry),
            Some(_) => std::slice::from_ref(&HOLE),
            None => &self.entries[group],
        }
    }

    pub(super) fn sampler_entries(&self) -> &[(u32, Option<[u8; 44]>)] {
        self.sampled
            .as_ref()
            .map_or(self.sampler_entries.as_slice(), |live| {
                std::slice::from_ref(&live.sampler)
            })
    }

    pub(super) fn image_map(&self) -> &[n::ImageMapEntry] {
        self.sampled
            .as_ref()
            .map_or(self.map.as_slice(), |live| live.map.as_slice())
    }

    pub(super) fn discard_construction(&mut self) {
        self.specializations = Vec::new();
        self.samplers = Vec::new();
        self.entries = Vec::new();
        self.handles = Vec::new();
        self.sampler_entries = Vec::new();
    }

    pub(super) fn finish(
        &mut self,
        runtime: &Runtime,
        stage: n::Stage,
        sampled_capacity: u32,
    ) -> Result<(), Error> {
        self.dependencies.finish(runtime)?;
        if self.sampled.is_some() {
            return Ok(());
        }
        self.runtime_sampled_images =
            capacity::runtime_sampled_images(stage, &self.specializations, sampled_capacity);
        if self.runtime_sampled_images {
            self.abi = "runtime-sampled-heap";
        } else {
            sampled_capacities(&mut self.specializations, sampled_capacity);
        }
        for (spec, entries) in self.specializations.iter().zip(&mut self.entries) {
            entries.resize_with(spec.count as usize, || Entry {
                handle: u32::MAX,
                attached: None,
                access: 0,
                origins: 0,
            });
        }
        self.declarations = resources::declarations(
            stage,
            &self.specializations,
            &self.samplers,
            self.runtime_sampled_images,
        )
        .into();
        self.map = self
            .specializations
            .iter()
            .zip(&self.entries)
            .flat_map(|(spec, entries)| {
                entries
                    .iter()
                    .enumerate()
                    .map(|(element, entry)| n::ImageMapEntry {
                        guest_handle: entry.handle,
                        binding: spec.binding,
                        // No guest texture handle can name a capacity slot.
                        // Retain an invalid element even for a corrupt sentinel lookup.
                        element: if entry.handle == u32::MAX {
                            u32::MAX
                        } else {
                            element as u32
                        },
                        sampler_policy: 0,
                    })
            })
            .collect();
        if let Some(spec) = self.samplers.first() {
            self.map.extend(self.sampler_entries.iter().enumerate().map(
                |(element, &(handle, parameters))| n::ImageMapEntry {
                    guest_handle: handle,
                    binding: spec.binding,
                    element: element as u32,
                    sampler_policy: n::SamplerBinding::encode_policy(
                        parameters.as_ref().map_or([7; 3], |parameters| {
                            [parameters[2], parameters[3], parameters[4]]
                        }),
                    ),
                },
            ));
        }
        self.map
            .sort_unstable_by_key(|entry| (entry.binding, entry.guest_handle));
        self.finish_directory_groups()?;
        self.schedule = schedule::Schedule::new(self);
        self.retain_sampled = !self.schedule.images().is_empty()
            && self.specializations.iter().all(|spec| {
                spec.kind == n::ImageKind::Sampled
                    && spec.shape != n::ImageShape::Buffer
                    && spec.access & n::ACCESS_WRITE == 0
            });
        // Construction indexes are not retained. Immutable readers keep the
        // ordered handles and their own access unions alongside the typed ABI.
        self.handles = Vec::new();
        Ok(())
    }

    /// Builder candidates carry no instructions; this group owns their union.
    pub(super) fn add(
        &mut self,
        stage: n::Stage,
        mut spec: n::ImageBinding,
        handle: u32,
        attached: Option<AttachedTexture>,
        instruction: u32,
        opaque: bool,
    ) -> Result<usize, Error> {
        let access = spec.access;
        let origin = if opaque { 2 } else { 1 };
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
            self.specializations.push(spec);
            self.entries.push(Vec::new());
            self.handles.push(Default::default());
            self.specializations.len() - 1
        };
        self.instruction(index, instruction);
        let group = &mut self.specializations[index];
        group.access |= access;
        let entries = &mut self.entries[index];
        match self.handles[index].entry(handle) {
            hash_map::Entry::Occupied(entry) => {
                entries[*entry.get()].access |= access;
                entries[*entry.get()].origins |= origin;
            }
            hash_map::Entry::Vacant(entry) => {
                entry.insert(entries.len());
                entries.push(Entry {
                    handle,
                    attached,
                    access,
                    origins: origin,
                });
                group.count = u32::try_from(entries.len()).map_err(|_| Error::Argument)?;
            }
        }
        Ok(index)
    }

    pub(super) fn instruction(&mut self, index: usize, instruction: u32) {
        let group = &mut self.specializations[index];
        if group.instructions.last() != Some(&instruction)
            && !group.instructions.contains(&instruction)
        {
            group.instructions.push(instruction);
        }
    }
}
