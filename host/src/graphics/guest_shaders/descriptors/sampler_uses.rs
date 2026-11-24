//! Captured sampler requirements and immutable view classes retain their owners.
//! Only an opaque handle admits the full sampler/view Cartesian eligibility set.
use super::*;
use nvn::{SamplerViewRequirements as Requirements, abi as vk};
pub(super) mod stats;
use stats::Count;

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
        stats::add(Count::ViewProducts, 1);
        stats::add(Count::ViewRows, rows.len());
        let mut classes = rows
            .filter_map(|(view, _)| Self::from_view(view))
            .collect::<Vec<_>>();
        classes.sort_unstable_by_key(|c| (c.format.as_raw(), c.aspects.as_raw(), c.swizzled));
        classes.dedup();
        stats::add(Count::ViewClasses, classes.len());
        classes.into()
    }

    fn qualify(
        self,
        requirements: Requirements,
        stages: vk::ShaderStageFlags,
        device: &nvn::Preparation,
    ) -> Result<(), BootFault> {
        stats::add(Count::ViewChecks, 1);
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
    fn sampler_views(&self) -> &Arc<[ViewClass]> {
        self.sampler_views
            .get_or_init(|| match self.elements.catalogue() {
                Some(rows) => rows
                    .sampler_views
                    .get_or_init(|| ViewClass::collect(rows.values()))
                    .clone(),
                None => ViewClass::collect(self.elements.values()),
            })
    }
}

#[derive(Default)]
pub(super) struct Uses {
    stages: vk::ShaderStageFlags,
    // Group indices refer only to this immutable selected Descriptors owner.
    wide: Vec<(usize, Requirements)>,
    direct: Vec<(ViewClass, Requirements)>,
}

impl Uses {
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
        let Some((_, rows)) = &self.samplers else {
            return Ok(());
        };
        if !rows.uses_required() {
            return Ok(());
        }
        stats::add(Count::Captures, 1);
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
                    let requirements = sampler.native(integer)?.views;
                    if requirements.is_empty() {
                        continue;
                    }
                    // An exact word never borrows the opaque array's union.
                    if let Some((view, _)) = group.elements.get(&(word & TIC_MASK))
                        && let Some(class) = ViewClass::from_view(view)
                    {
                        stats::add(Count::KnownPairs, 1);
                        self.sampler_uses.direct(class, requirements);
                    }
                } else {
                    let requirements = rows.all_uses(integer)?;
                    if requirements.is_empty() {
                        continue;
                    }
                    stats::add(Count::OpaqueUses, 1);
                    group.sampler_views();
                    self.sampler_uses.wide(index, requirements);
                }
            }
        }
        Ok(())
    }

    pub(in crate::graphics::guest_shaders) fn qualify_sampler_uses(
        &self,
        device: &nvn::Preparation,
    ) -> Result<(), BootFault> {
        for &(group, requirements) in &self.sampler_uses.wide {
            for &class in self.images[group].sampler_views().iter() {
                class.qualify(requirements, self.sampler_uses.stages, device)?;
            }
        }
        for &(class, requirements) in &self.sampler_uses.direct {
            class.qualify(requirements, self.sampler_uses.stages, device)?;
        }
        Ok(())
    }
}
