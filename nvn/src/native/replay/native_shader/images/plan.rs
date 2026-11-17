//! Typed groups own descriptor cardinality and exact handle membership.
use super::*;
use std::collections::{HashMap, hash_map};

pub(super) struct Entry {
    pub handle: u32,
    pub attached: Option<AttachedTexture>,
    /// Union of the instructions admitting this handle, not its entire type group.
    pub access: u32,
}

#[derive(Default)]
pub(in crate::native::replay::native_shader) struct Plan {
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
}

impl Plan {
    /// The source recipe has one freshly admitted non-null handle and a
    /// first-use-ordered instruction union. No construction index is needed.
    pub(super) fn install_single_sampled(
        &mut self,
        stage: n::Stage,
        mut spec: n::ImageBinding,
        handle: u32,
        attached: AttachedTexture,
        instructions: &[u32],
    ) {
        spec.binding = stage.native_index() as u32 * n::IMAGE_BINDING_STRIDE;
        spec.count = 1;
        spec.instructions = instructions.to_vec();
        self.entries.push(vec![Entry {
            handle,
            attached: Some(attached),
            access: spec.access,
        }]);
        self.specializations.push(spec);
    }

    pub(super) fn finish(
        &mut self,
        runtime: &Runtime,
        stage: n::Stage,
        sampled_capacity: u32,
    ) -> Result<(), Error> {
        self.dependencies.finish(runtime)?;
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
    ) -> Result<(), Error> {
        let access = spec.access;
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
        let group = &mut self.specializations[index];
        group.access |= access;
        // A usage visits all its candidates together. Its last admitted
        // instruction already proves membership without another union scan.
        if group.instructions.last() != Some(&instruction)
            && !group.instructions.contains(&instruction)
        {
            group.instructions.push(instruction);
        }
        let entries = &mut self.entries[index];
        match self.handles[index].entry(handle) {
            hash_map::Entry::Occupied(entry) => {
                entries[*entry.get()].access |= access;
            }
            hash_map::Entry::Vacant(entry) => {
                entry.insert(entries.len());
                entries.push(Entry {
                    handle,
                    attached,
                    access,
                });
                group.count = u32::try_from(entries.len()).map_err(|_| Error::Argument)?;
            }
        }
        Ok(())
    }
}
