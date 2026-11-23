//! Procedure typing borrows the exact executable or its original pending link.
use super::{
    compilation::{Pending, Selection},
    *,
};
use std::{collections::VecDeque, mem::size_of, sync::atomic::Ordering::Relaxed};

struct Signature {
    images: Vec<n::ImageBinding>,
    samplers: Vec<n::SamplerBinding>,
    constant_policy: (u32, bool),
}

struct Variant {
    signature: Signature,
    caps: startup::ShaderCaps,
    product: Product,
    bytes: usize,
}

enum Product {
    Pending(Weak<Pending>),
    Ready {
        artifact: Weak<n::Artifact>,
        receipt: Option<n::ArtifactUse>,
        link: Arc<StageLink>,
    },
}

impl Product {
    fn lend(&self) -> Option<Selection> {
        match self {
            Self::Pending(pending) => Some(Selection::Pending(pending.upgrade()?)),
            Self::Ready {
                artifact,
                receipt,
                link,
            } => Some(Selection::Ready((
                artifact.upgrade()?,
                link.clone(),
                *receipt,
            ))),
        }
    }

    fn ready(
        artifact: &Arc<n::Artifact>,
        link: &Arc<StageLink>,
        receipt: Option<n::ArtifactUse>,
    ) -> Self {
        Self::Ready {
            artifact: Arc::downgrade(artifact),
            link: link.clone(),
            receipt,
        }
    }
}

#[derive(Default)]
pub(super) struct Executables {
    entries: VecDeque<Variant>,
    bytes: usize,
}

impl StageTemplate {
    pub(super) fn executable(
        &self,
        material: &resident::Material,
        compilation: &mut Compilation,
        constant_policy: (u32, bool),
        caps: &nvn::GpuCaps,
    ) -> Result<Selection, BootFault> {
        let (readonly, qualified) = constant_policy;
        if let Some((artifact, link)) = material.cached_executable(
            compilation,
            &self.source,
            self.graphics.as_ref(),
            readonly,
            qualified,
            caps,
        )? {
            compilation.material_link_hits += 1;
            self.counts.executable_hits.fetch_add(1, Relaxed);
            self.counts.executable_owner_hits.fetch_add(1, Relaxed);
            return Ok(Selection::Ready((artifact, link, None)));
        }
        let device = startup::ShaderCaps::from(caps);
        let hit =
            self.executables
                .lock()
                .map_err(fault)?
                .lend(self, material, constant_policy, device);
        let selected = if let Some(hit) = hit {
            compilation.material_link_hits += 1;
            self.counts.executable_hits.fetch_add(1, Relaxed);
            if let Selection::Ready((artifact, _, Some(receipt))) = &hit {
                compilation.compiler.touch_artifact(*receipt, artifact);
            }
            hit
        } else {
            let mut spec = n::Specialization {
                readonly_constant_banks: readonly,
                qualified_constant_domain: qualified,
                ..Default::default()
            };
            if let Some(graphics) = &self.graphics {
                graphics.specialize(self.program.analysis.program.stage, &mut spec);
            }
            material.descriptors.specialize(&mut spec);
            let signature = Signature {
                images: spec.images.clone(),
                samplers: spec.samplers.clone(),
                constant_policy,
            };
            let spec = device.specialize(&self.source, spec)?;
            // No procedure or material lock spans persistence, executor
            // admission, or a wait on someone else's exact generation.
            let selected = compilation.request(&self.source, spec)?;
            compilation.material_link_builds += 1;
            self.counts.executable_builds.fetch_add(1, Relaxed);
            self.executables
                .lock()
                .map_err(fault)?
                .insert(signature, device, &selected);
            selected
        };
        if let Selection::Ready((artifact, link, receipt)) = &selected {
            self.remember_material(material, constant_policy, caps, artifact, link, *receipt)?;
        }
        Ok(selected)
    }

    pub(super) fn remember_material(
        &self,
        material: &resident::Material,
        (readonly, qualified): (u32, bool),
        caps: &nvn::GpuCaps,
        artifact: &Arc<n::Artifact>,
        link: &Arc<StageLink>,
        receipt: Option<n::ArtifactUse>,
    ) -> Result<(), BootFault> {
        material.remember_executable(
            &self.source,
            self.graphics.as_ref(),
            readonly,
            qualified,
            caps,
            artifact,
            link,
            receipt,
        )
    }
}

impl Executables {
    fn lend(
        &mut self,
        template: &StageTemplate,
        material: &resident::Material,
        constant_policy: (u32, bool),
        caps: startup::ShaderCaps,
    ) -> Option<Selection> {
        let (index, hit) = self.entries.iter().enumerate().find_map(|(i, entry)| {
            if entry.caps != caps {
                return None;
            }
            template.counts.executable_type_checks.fetch_add(1, Relaxed);
            entry
                .signature
                .matches(&material.descriptors, constant_policy)
                .then(|| (i, entry.product.lend()))
                .and_then(|(i, product)| Some((i, product?)))
        })?;
        let entry = self.entries.remove(index).unwrap();
        self.entries.push_front(entry);
        Some(hit)
    }

    fn insert(&mut self, signature: Signature, caps: startup::ShaderCaps, selected: &Selection) {
        let product = match selected {
            Selection::Pending(pending) => Product::Pending(Arc::downgrade(pending)),
            Selection::Ready((artifact, link, receipt)) => Product::ready(artifact, link, *receipt),
        };
        let bytes = size_of::<Variant>() + signature.bytes() + 2 * size_of::<usize>();
        self.retain(Variant {
            signature,
            caps,
            product,
            bytes,
        });
    }

    pub(super) fn promote(
        &mut self,
        pending: &Arc<Pending>,
        artifact: &Arc<n::Artifact>,
        link: &Arc<StageLink>,
        receipt: Option<n::ArtifactUse>,
    ) {
        let Some(index) = self.entries.iter().position(|entry| {
            matches!(&entry.product, Product::Pending(owner) if owner.as_ptr() == Arc::as_ptr(pending))
        }) else { return; };
        let mut entry = self.entries.remove(index).unwrap();
        self.bytes -= entry.bytes;
        entry.product = Product::ready(artifact, link, receipt);
        self.retain(entry);
    }

    fn retain(&mut self, mut entry: Variant) {
        const LIMIT: usize = 256 * 1024;
        // Retention owns only exact type metadata, never the module, a
        // descriptor scope, or a pending compiler job.
        if let Product::Ready { link, .. } = &entry.product {
            entry.bytes += size_of::<StageLink>() + link.layout.metadata_bytes();
        }
        if entry.bytes <= LIMIT {
            while self.entries.len() >= 8 || self.bytes + entry.bytes > LIMIT {
                self.bytes -= self.entries.pop_back().unwrap().bytes;
            }
            self.bytes += entry.bytes;
            self.entries.push_front(entry);
        }
    }
}

impl Signature {
    fn matches(
        &self,
        descriptors: &Descriptors<CheckedView>,
        constant_policy: (u32, bool),
    ) -> bool {
        self.constant_policy == constant_policy
            && self.images.len() == descriptors.images.len()
            && self
                .images
                .iter()
                .zip(&descriptors.images)
                .all(|(a, b)| *a == b.declaration)
            && self.samplers.len() == usize::from(descriptors.samplers.is_some())
            && self
                .samplers
                .iter()
                .zip(descriptors.samplers.iter())
                .all(|(a, (binding, rows))| {
                    a.binding == *binding
                        && a.count == rows.entries.len() as u32
                        && a.address_modes == rows.modes
                })
    }

    fn bytes(&self) -> usize {
        self.images.capacity() * size_of::<n::ImageBinding>()
            + self.samplers.capacity() * size_of::<n::SamplerBinding>()
            + self
                .images
                .iter()
                .map(|image| std::mem::size_of_val(image.instructions.as_slice()))
                .sum::<usize>()
            + self
                .samplers
                .iter()
                .map(|sampler| std::mem::size_of_val(sampler.address_modes.as_slice()))
                .sum::<usize>()
    }
}
