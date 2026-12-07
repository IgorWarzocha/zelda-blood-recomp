//! Procedure typing borrows the exact executable or its original pending link.
use super::{
    compilation::{Pending, Selection},
    *,
};
use std::{
    collections::VecDeque,
    mem::size_of,
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
};

struct Signature {
    images: Vec<n::ImageBinding>,
    samplers: Vec<n::SamplerBinding>,
    constant_policy: (u32, u32),
}

struct Variant {
    signature: Signature,
    caps: startup::ShaderCaps,
    product: Product,
    touched_epoch: AtomicU64,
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
        material: &Arc<resident::Material>,
        compilation: &Mutex<Compilation>,
        touch_epoch: &AtomicU64,
        constant_policy: (u32, u32),
        caps: &nvn::GpuCaps,
    ) -> Result<Selection, BootFault> {
        let (readonly, qualified) = constant_policy;
        let epoch = touch_epoch.load(Relaxed);
        if let Some((artifact, link, touch)) = material.cached_executable(
            &self.source,
            self.graphics.as_ref(),
            self.program.analysis.program.stage,
            readonly,
            qualified,
            caps,
            epoch,
        )? {
            if let Some(receipt) = touch {
                compilation
                    .lock()
                    .map_err(fault)?
                    .compiler
                    .touch_artifact(receipt, &artifact);
            }
            if platform::frame_trace::configured() {
                self.counts.executable_hits.fetch_add(1, Relaxed);
                self.counts.executable_owner_hits.fetch_add(1, Relaxed);
            }
            return Ok(Selection::Ready((artifact, link, None)));
        }
        let device = startup::ShaderCaps::from(caps);
        let hit = {
            let guard = self.executables.read().map_err(fault)?;
            guard.lend(self, material, constant_policy, device, epoch)
        };
        let selected = if let Some((index, hit, needs_touch)) = hit {
            if index != 0
                && let Ok(mut guard) = self.executables.try_write()
            {
                guard.promote_index(material, constant_policy, device);
            }
            if platform::frame_trace::configured() {
                self.counts.executable_hits.fetch_add(1, Relaxed);
            }
            if needs_touch && let Selection::Ready((artifact, _, Some(receipt))) = &hit {
                compilation
                    .lock()
                    .map_err(fault)?
                    .compiler
                    .touch_artifact(*receipt, artifact);
            }
            hit
        } else {
            let mut spec = n::Specialization {
                readonly_constant_banks: readonly,
                qualified_constant_banks: qualified,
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
            let (selected, epoch) = {
                let mut guard = compilation.lock().map_err(fault)?;
                let selected = guard.request(&self.source, spec)?;
                let epoch = touch_epoch.fetch_add(1, Relaxed) + 1;
                (selected, epoch)
            };
            self.counts.executable_builds.fetch_add(1, Relaxed);
            self.executables
                .write()
                .map_err(fault)?
                .insert(signature, device, &selected, epoch);
            selected
        };
        if let Selection::Ready((artifact, link, receipt)) = &selected {
            let epoch = touch_epoch.load(Relaxed);
            self.remember_material(
                material,
                constant_policy,
                caps,
                artifact,
                link,
                *receipt,
                epoch,
            )?;
        }
        Ok(selected)
    }

    pub(super) fn remember_material(
        &self,
        material: &resident::Material,
        (readonly, qualified): (u32, u32),
        caps: &nvn::GpuCaps,
        artifact: &Arc<n::Artifact>,
        link: &Arc<StageLink>,
        receipt: Option<n::ArtifactUse>,
        touch_epoch: u64,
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
            touch_epoch,
        )
    }
}

impl Executables {
    fn lend(
        &self,
        template: &StageTemplate,
        material: &resident::Material,
        constant_policy: (u32, u32),
        caps: startup::ShaderCaps,
        touch_epoch: u64,
    ) -> Option<(usize, Selection, bool)> {
        self.entries.iter().enumerate().find_map(|(i, entry)| {
            if entry.caps != caps {
                return None;
            }
            if platform::frame_trace::configured() {
                template.counts.executable_type_checks.fetch_add(1, Relaxed);
            }
            entry
                .signature
                .matches(&material.descriptors, constant_policy)
                .then(|| {
                    let product = entry.product.lend()?;
                    let needs_touch = matches!(product, Selection::Ready((_, _, Some(_))))
                        && entry.touched_epoch.load(Relaxed) != touch_epoch
                        && entry.touched_epoch.swap(touch_epoch, Relaxed) != touch_epoch;
                    Some((i, product, needs_touch))
                })
                .flatten()
        })
    }

    fn promote_index(
        &mut self,
        material: &resident::Material,
        constant_policy: (u32, u32),
        caps: startup::ShaderCaps,
    ) {
        if let Some(index) = self.entries.iter().position(|entry| {
            entry.caps == caps
                && entry
                    .signature
                    .matches(&material.descriptors, constant_policy)
        }) && index != 0
        {
            let entry = self.entries.remove(index).unwrap();
            self.entries.push_front(entry);
        }
    }

    fn insert(
        &mut self,
        signature: Signature,
        caps: startup::ShaderCaps,
        selected: &Selection,
        touch_epoch: u64,
    ) {
        let product = match selected {
            Selection::Pending(pending) => Product::Pending(Arc::downgrade(pending)),
            Selection::Ready((artifact, link, receipt)) => Product::ready(artifact, link, *receipt),
        };
        let bytes = size_of::<Variant>() + signature.bytes() + 2 * size_of::<usize>();
        self.retain(Variant {
            signature,
            caps,
            product,
            touched_epoch: AtomicU64::new(touch_epoch),
            bytes,
        });
    }

    pub(super) fn promote(
        &mut self,
        pending: &Arc<Pending>,
        artifact: &Arc<n::Artifact>,
        link: &Arc<StageLink>,
        receipt: Option<n::ArtifactUse>,
        touch_epoch: u64,
    ) {
        let Some(index) = self.entries.iter().position(|entry| {
            matches!(&entry.product, Product::Pending(owner) if owner.as_ptr() == Arc::as_ptr(pending))
        }) else { return; };
        let mut entry = self.entries.remove(index).unwrap();
        self.bytes -= entry.bytes;
        entry.product = Product::ready(artifact, link, receipt);
        entry.touched_epoch.store(touch_epoch, Relaxed);
        self.retain(entry);
    }

    fn retain(&mut self, mut entry: Variant) {
        const LIMIT: usize = 4 * 1024 * 1024;
        // Retention owns only exact type metadata, never the module, a
        // descriptor scope, or a pending compiler job.
        if let Product::Ready { link, .. } = &entry.product {
            entry.bytes += size_of::<StageLink>() + link.layout.metadata_bytes();
        }
        if entry.bytes <= LIMIT {
            while self.entries.len() >= 32 || self.bytes + entry.bytes > LIMIT {
                self.bytes -= self.entries.pop_back().unwrap().bytes;
            }
            self.bytes += entry.bytes;
            self.entries.push_front(entry);
        }
    }
}

impl Signature {
    fn matches(&self, descriptors: &Descriptors<CheckedView>, constant_policy: (u32, u32)) -> bool {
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
