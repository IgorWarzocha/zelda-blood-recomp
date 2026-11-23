//! Executable typing follows the retained procedure, independent of descriptor authority.
use super::*;
use std::{collections::VecDeque, mem::size_of, sync::atomic::Ordering::Relaxed};

pub(super) struct Executable {
    pub artifact: Arc<n::Artifact>,
    pub link: Arc<StageLink>,
}
struct Signature {
    images: Vec<n::ImageBinding>,
    samplers: Vec<n::SamplerBinding>,
    readonly_constant_banks: u32,
    qualified_constant_domain: bool,
}
struct Variant {
    signature: Signature,
    caps: startup::ShaderCaps,
    artifact: Weak<n::Artifact>,
    artifact_use: Option<n::ArtifactUse>,
    link: Arc<StageLink>,
    bytes: usize,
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
        readonly_constant_banks: u32,
        qualified_constant_domain: bool,
        caps: &nvn::GpuCaps,
    ) -> Result<Executable, BootFault> {
        if let Some((artifact, link)) = material.cached_executable(
            compilation,
            &self.source,
            self.graphics.as_ref(),
            readonly_constant_banks,
            qualified_constant_domain,
            caps,
        )? {
            compilation.material_link_hits += 1;
            self.counts.executable_hits.fetch_add(1, Relaxed);
            self.counts.executable_owner_hits.fetch_add(1, Relaxed);
            return Ok(Executable { artifact, link });
        }
        // A new material must establish its type once. Release the procedure
        // index before publishing the qualified result into the material owner.
        let (result, receipt) = self.executables.lock().map_err(fault)?.select(
            self,
            material,
            compilation,
            readonly_constant_banks,
            qualified_constant_domain,
            caps,
        )?;
        material.remember_executable(
            &self.source,
            self.graphics.as_ref(),
            readonly_constant_banks,
            qualified_constant_domain,
            caps,
            &result.artifact,
            &result.link,
            receipt,
        )?;
        Ok(result)
    }
}

impl Executables {
    pub(super) fn select(
        &mut self,
        template: &StageTemplate,
        material: &resident::Material,
        compilation: &mut Compilation,
        readonly_constant_banks: u32,
        qualified_constant_domain: bool,
        caps: &nvn::GpuCaps,
    ) -> Result<(Executable, Option<n::ArtifactUse>), BootFault> {
        let device = startup::ShaderCaps::from(caps);
        let hit = self.entries.iter().enumerate().find_map(|(i, entry)| {
            if entry.caps != device {
                return None;
            }
            template.counts.executable_type_checks.fetch_add(1, Relaxed);
            entry
                .signature
                .matches(
                    &material.descriptors,
                    readonly_constant_banks,
                    qualified_constant_domain,
                )
                .then(|| entry.artifact.upgrade().map(|artifact| (i, artifact)))
                .flatten()
        });
        if let Some((i, artifact)) = hit {
            let entry = self.entries.remove(i).unwrap();
            if let Some(receipt) = entry.artifact_use {
                compilation.compiler.touch_artifact(receipt, &artifact);
            }
            let link = entry.link.clone();
            let receipt = entry.artifact_use;
            self.entries.push_front(entry);
            compilation.material_link_hits += 1;
            template.counts.executable_hits.fetch_add(1, Relaxed);
            return Ok((Executable { artifact, link }, receipt));
        }
        let mut spec = n::Specialization {
            readonly_constant_banks,
            qualified_constant_domain,
            ..Default::default()
        };
        if let Some(graphics) = &template.graphics {
            graphics.specialize(template.program.analysis.program.stage, &mut spec);
        }
        material.descriptors.specialize(&mut spec);
        let signature = Signature {
            images: spec.images.clone(),
            samplers: spec.samplers.clone(),
            readonly_constant_banks,
            qualified_constant_domain,
        };
        let spec = device.specialize(&template.source, spec)?;
        let (artifact, link, artifact_use) = compilation.compile(&template.source, &spec, caps)?;
        compilation.material_link_builds += 1;
        template.counts.executable_builds.fetch_add(1, Relaxed);
        let bytes = size_of::<Variant>()
            + signature.bytes()
            + 2 * size_of::<usize>()
            + size_of::<StageLink>()
            + link.layout.metadata_bytes();
        // This index owns only type metadata. Artifacts remain under the compiler's
        // original byte budget; no row, descriptor scope or packet is held here.
        const LIMIT: usize = 256 * 1024;
        if bytes <= LIMIT {
            while self.entries.len() >= 8 || self.bytes + bytes > LIMIT {
                let Some(old) = self.entries.pop_back() else {
                    break;
                };
                self.bytes -= old.bytes;
            }
            self.bytes += bytes;
            self.entries.push_front(Variant {
                signature,
                caps: device,
                artifact: Arc::downgrade(&artifact),
                artifact_use,
                link: link.clone(),
                bytes,
            });
        }
        Ok((Executable { artifact, link }, artifact_use))
    }
}

impl Signature {
    fn matches(
        &self,
        descriptors: &Descriptors<CheckedView>,
        readonly_constant_banks: u32,
        qualified_constant_domain: bool,
    ) -> bool {
        self.readonly_constant_banks == readonly_constant_banks
            && self.qualified_constant_domain == qualified_constant_domain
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
