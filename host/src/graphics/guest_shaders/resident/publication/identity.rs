//! Only the physical shader input generation is retained here. Fresh pointer
//! history and descriptor receipts remain on the admitting StagePacket.
use super::*;

#[derive(Clone, Copy)]
#[repr(usize)]
pub(in crate::graphics::guest_shaders) enum PacketBuild {
    Empty,
    Mutable,
    Unretained,
    Code,
    Layout,
    Material,
    Roots,
    Driver,
    Banks,
    Windows,
    Hints,
    Mapping,
}

pub(super) struct Identity {
    source: Arc<n::Source>,
    artifact: Arc<n::Artifact>,
    layout: nvn::DescriptorLayout,
    material: std::sync::Weak<Material>,
    banks: Banks,
    windows: Vec<roots::Window>,
    hints: Vec<Option<u64>>,
    words: stages::RootWords,
    runtime: bool,
    driver_patch: Option<(u64, u64)>,
    diagnostic: bool,
}
impl Identity {
    pub fn capture(input: &PacketInputs<'_>, diagnostic: bool) -> Self {
        Self {
            source: input.source.clone(),
            artifact: input.artifact.clone(),
            layout: input.layout.clone(),
            material: Arc::downgrade(input.material),
            banks: input.banks.clone(),
            windows: input.windows.to_vec(),
            hints: input.hint_pointers.to_vec(),
            words: input.words,
            runtime: input.runtime_directory,
            driver_patch: input.driver_patch,
            diagnostic,
        }
    }
    pub fn mismatch(
        &self,
        input: &PacketInputs<'_>,
        diagnostic: bool,
        omit_first: bool,
        prefixes: &[usize; n::CBUF_COUNT],
        logical_banks: u32,
    ) -> Option<PacketBuild> {
        use PacketBuild::*;
        if !self.same_code(input, diagnostic) {
            return Some(Code);
        }
        if !self.layout.same_owner(input.layout) || self.runtime != input.runtime_directory {
            return Some(Layout);
        }
        if self.material.as_ptr() != Arc::as_ptr(input.material) {
            return Some(Material);
        }
        if self.words != input.words {
            return Some(Roots);
        }
        if self.driver_patch != input.driver_patch {
            return Some(Driver);
        }
        if !self
            .banks
            .banks
            .iter()
            .zip(&input.banks.banks)
            .enumerate()
            .all(|(slot, (a, b))| {
                if let (Bank::Bytes(a), Bank::Bytes(b)) = (a, b) {
                    let prefix = if logical_banks & (1 << slot) != 0 {
                        usize::MAX
                    } else {
                        prefixes[slot]
                    };
                    let ignored = (omit_first && slot == 0).then_some(0x644);
                    a.same_prefix(b, prefix, ignored)
                } else {
                    same_bank(a, b)
                }
            })
        {
            return Some(Banks);
        }
        if self.windows != input.windows {
            return Some(Windows);
        }
        if self.hints != input.hint_pointers {
            return Some(Hints);
        }
        None
    }
    pub fn same_code(&self, input: &PacketInputs<'_>, diagnostic: bool) -> bool {
        self.diagnostic == diagnostic
            && Arc::ptr_eq(&self.source, input.source)
            && Arc::ptr_eq(&self.artifact, input.artifact)
    }
}
pub(super) fn same_bank(a: &Bank, b: &Bank) -> bool {
    match (a, b) {
        (Bank::Empty, Bank::Empty) => true,
        (Bank::Guest(a), Bank::Guest(b)) => a == b,
        (Bank::Bytes(a), Bank::Bytes(b)) => a.same(b),
        (Bank::Source { offset: a, len: x }, Bank::Source { offset: b, len: y }) => {
            a == b && x == y
        }
        _ => false,
    }
}

#[derive(Default)]
pub(super) struct MappingProof {
    revision: u64,
    owners: Box<[nvn::MapWitness]>,
    holes: Box<[nvn::MapVacancy]>,
}
impl MappingProof {
    pub fn capture(
        device: &Device,
        uses: &[PhysicalUse],
        checks: &[nvn::NullCheck],
        holes: &[nvn::MapVacancy],
    ) -> Self {
        let mut owners: Vec<_> = uses
            .iter()
            .flat_map(|u| u.range.mapping_witnesses())
            .chain(checks.iter().flat_map(nvn::NullCheck::mapping_witnesses))
            .collect();
        owners.sort_unstable_by_key(nvn::MapWitness::identity);
        owners.dedup_by_key(|owner| owner.identity());
        Self {
            revision: device.mapping_revision(),
            owners: owners.into_boxed_slice(),
            holes: holes.into(),
        }
    }
    pub fn current(&mut self, device: &Device) -> bool {
        let revision = device.mapping_revision();
        if (self.revision == revision || self.owners.iter().all(nvn::MapWitness::current))
            && self.holes.iter().all(nvn::MapVacancy::current)
        {
            self.revision = revision;
            true
        } else {
            false
        }
    }
}
