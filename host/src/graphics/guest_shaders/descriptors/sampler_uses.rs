//! Captured sampler requirements and immutable view classes retain their owners.
//! Only an opaque handle admits the full sampler/view Cartesian eligibility set.
use super::*;
use nvn::{SamplerViewRequirements as Requirements, abi as vk};

pub(super) struct Qualification {
    device: nvn::SamplerViewDevice,
    stages: vk::ShaderStageFlags,
    requirements: Requirements,
}

impl Qualification {
    fn covers(&self, other: &Self) -> bool {
        self.device == other.device
            && self.stages == other.stages
            && self.requirements.union(other.requirements) == self.requirements
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) struct ViewClass {
    format: vk::Format,
    aspects: vk::ImageAspectFlags,
    swizzled: bool,
}

impl ViewClass {
    fn from_view(view: &CheckedView) -> Option<Self> {
        let CheckedView::Image(image) = view else {
            return None;
        };
        let view = image.info();
        let swizzled = view
            .swizzle
            .into_iter()
            .zip([
                vk::ComponentSwizzle::R,
                vk::ComponentSwizzle::G,
                vk::ComponentSwizzle::B,
                vk::ComponentSwizzle::A,
            ])
            .any(|(actual, identity)| {
                actual != vk::ComponentSwizzle::IDENTITY && actual != identity
            });
        Some(Self {
            format: view.format,
            aspects: view.aspects,
            swizzled,
        })
    }

    fn collect<'a>(rows: impl ExactSizeIterator<Item = &'a (CheckedView, u32)>) -> Arc<[Self]> {
        let mut classes = rows
            .filter_map(|(view, _)| Self::from_view(view))
            .collect::<Vec<_>>();
        classes.sort_unstable_by_key(|c| (c.format.as_raw(), c.aspects.as_raw(), c.swizzled));
        classes.dedup();
        classes.into()
    }

    fn qualify(
        self,
        requirements: Requirements,
        stages: vk::ShaderStageFlags,
        device: &nvn::Preparation,
    ) -> Result<(), BootFault> {
        device
            .sampler_view_supported(
                requirements,
                self.format,
                self.aspects,
                self.swizzled,
                stages,
            )
            .map_err(fault)
    }
}

impl Group<CheckedView> {
    pub(super) fn sampler_views(&self) -> &Arc<[ViewClass]> {
        self.sampler_views
            .get_or_init(|| match self.elements.catalogue() {
                Some(rows) => rows
                    .sampler_views
                    .get_or_init(|| ViewClass::collect(rows.values()))
                    .clone(),
                None => ViewClass::collect(self.elements.values()),
            })
    }

    fn qualify_sampler_views(
        &self,
        requirements: Requirements,
        stages: vk::ShaderStageFlags,
        owner: nvn::SamplerViewDevice,
        device: &nvn::Preparation,
    ) -> Result<(), BootFault> {
        let proof = Qualification {
            device: owner,
            stages,
            requirements,
        };
        let retained = self
            .elements
            .catalogue()
            .map(|rows| &rows.sampler_qualification);
        if retained
            .and_then(|cell| cell.get())
            .is_some_and(|prior| prior.covers(&proof))
        {
            return Ok(());
        }
        for &class in self.sampler_views().iter() {
            class.qualify(requirements, stages, device)?;
        }
        if let Some(cell) = retained {
            let _ = cell.set(proof);
        }
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Uses {
    stages: vk::ShaderStageFlags,
    // Group indices refer only to this immutable selected Descriptors owner.
    wide: Vec<(usize, Requirements)>,
    direct: Vec<(ViewClass, Requirements)>,
    // Success concerns only immutable format/capability facts on this original
    // device. It never lends descriptor registration or resource authority.
    qualified: std::sync::OnceLock<nvn::SamplerViewDevice>,
}

impl Uses {
    pub(super) fn clone_unqualified(&self) -> Self {
        Self {
            stages: self.stages,
            wide: self.wide.clone(),
            direct: self.direct.clone(),
            qualified: std::sync::OnceLock::new(),
        }
    }

    pub(super) fn has_wide(&self, group: usize) -> bool {
        self.wide.iter().any(|&(id, _)| id == group)
    }

    pub(super) fn reindex_groups(&mut self, index: impl Fn(usize) -> usize) {
        for (group, _) in &mut self.wide {
            *group = index(*group);
        }
    }

    fn wide(&mut self, group: usize, requirements: Requirements) {
        if let Some((_, prior)) = self.wide.iter_mut().find(|(id, _)| *id == group) {
            *prior = prior.union(requirements);
        } else {
            self.wide.push((group, requirements));
        }
    }

    fn direct(&mut self, class: ViewClass, requirements: Requirements) {
        if let Some((_, prior)) = self.direct.iter_mut().find(|(old, _)| *old == class) {
            *prior = prior.union(requirements);
        } else {
            self.direct.push((class, requirements));
        }
    }

    pub(super) fn private_bytes(&self) -> usize {
        self.wide.capacity() * std::mem::size_of::<(usize, Requirements)>()
            + self.direct.capacity() * std::mem::size_of::<(ViewClass, Requirements)>()
    }
}

impl Descriptors<CheckedView> {
    pub(super) fn capture_sampler_uses(
        &mut self,
        analysis: &n::Analysis,
        words: &[Option<u32>],
    ) -> Result<(), BootFault> {
        self.sampler_uses = Uses::default();
        let Some((_, rows)) = &self.samplers else {
            return Ok(());
        };
        if !rows.uses_required() && !analysis.images.iter().any(|usage| usage.comparison) {
            return Ok(());
        }
        self.sampler_uses.stages = super::super::graphics::stage_flags(analysis.program.stage);
        // Preserve the original usage/group order for parameter validation.
        // The view metadata is already captured and its projection cannot fault.
        for (usage, word) in analysis.images.iter().zip(words) {
            if !consumes_sampler(*usage) {
                continue;
            }
            for (index, group) in self
                .images
                .iter()
                .enumerate()
                .filter(|(_, g)| g.declaration.instructions.contains(&usage.instruction))
            {
                let integer = group.declaration.component != n::Scalar::Float;
                if let Some(word) = word {
                    let Some(sampler) = rows.entries.get(&(word >> 20)) else {
                        continue;
                    };
                    let requirements = sampler
                        .native(integer)?
                        .views
                        .with_comparison(usage.comparison);
                    if requirements.is_empty() {
                        continue;
                    }
                    // An exact word never borrows the opaque array's union.
                    if let Some((view, _)) = group.elements.get(&(word & TIC_MASK))
                        && let Some(class) = ViewClass::from_view(view)
                    {
                        self.sampler_uses.direct(class, requirements);
                    }
                } else {
                    let requirements = rows.all_uses(integer)?.with_comparison(usage.comparison);
                    if requirements.is_empty() {
                        continue;
                    }
                    group.sampler_views();
                    self.sampler_uses.wide(index, requirements);
                }
            }
        }
        Ok(())
    }

    pub(in crate::graphics::guest_shaders) fn qualify_view_uses(
        &self,
        device: &nvn::Preparation,
    ) -> Result<(), BootFault> {
        let owner = device.sampler_view_device();
        if self.sampler_uses.qualified.get() == Some(&owner) {
            return Ok(());
        }
        for &(group, requirements) in &self.sampler_uses.wide {
            self.images[group].qualify_sampler_views(
                requirements,
                self.sampler_uses.stages,
                owner,
                device,
            )?;
        }
        for &(class, requirements) in &self.sampler_uses.direct {
            class.qualify(requirements, self.sampler_uses.stages, device)?;
        }
        self.qualify_storage_views(device)?;
        // One bounded original-device slot. Another device always runs its own
        // checks; neither a failure nor a racing publication grants it success.
        let _ = self.sampler_uses.qualified.set(owner);
        Ok(())
    }

    fn qualify_storage_views(&self, device: &nvn::Preparation) -> Result<(), BootFault> {
        for group in &self.images {
            let formatless = group.declaration.formatless_storage_access();
            if formatless == 0 {
                continue;
            }
            for (tic, (view, access)) in group.elements.iter() {
                let CheckedView::Image(image) = view else {
                    continue;
                };
                let access = formatless & *access;
                let format = image.info().format;
                device
                    .formatless_storage_view_supported(
                        format,
                        access & n::ACCESS_READ != 0,
                        access & n::ACCESS_WRITE != 0,
                    )
                    .map_err(|reason| {
                        let binding = group.declaration.binding;
                        fault(format!(
                            "native storage binding {binding} TIC {tic} ({format:?}): {reason}"
                        ))
                    })?;
            }
        }
        Ok(())
    }
}
