//! Native lookup ownership follows the currently selected original material.
use super::*;

#[derive(Default)]
pub(super) struct Lookup {
    owner: std::sync::Weak<Material>,
    runtime: bool,
    image: (u64, u32),
    uses: nvn::PhysicalInputs,
    checks: Arc<[nvn::NullCheck]>,
    proof: MappingProof,
}
impl Lookup {
    pub fn mappings_current(&mut self, device: &Device) -> bool {
        self.proof
            .current(device, self.uses.iter(), &self.checks, &[])
    }
    pub fn bind(
        &mut self,
        input: &PacketInputs<'_>,
        cache: &NativeCache,
        device: &mut Device,
    ) -> Result<((u64, u32), &nvn::PhysicalInputs, &Arc<[nvn::NullCheck]>), BootFault> {
        if self.owner.as_ptr() != Arc::as_ptr(input.material)
            || self.runtime != input.runtime_directory
            || !self.mappings_current(device)
        {
            let proof = MappingProof::capture(device);
            let mut uses = Vec::new();
            let mut checks = Vec::new();
            let image = input.material.lookup(
                input.runtime_directory,
                &cache.directories,
                device,
                &mut uses,
                &mut checks,
            )?;
            self.image = image;
            self.uses = uses.into();
            self.proof = proof;
            self.checks = checks.into();
            self.owner = Arc::downgrade(input.material);
            self.runtime = input.runtime_directory;
        }
        Ok((self.image, &self.uses, &self.checks))
    }
}
