//! A materialization borrow over one admitted invocation, independent of recipe retention.
use super::*;

pub(in crate::graphics::guest_shaders) struct PacketInputs<'a> {
    pub source: &'a Arc<n::Source>,
    pub artifact: &'a Arc<n::Artifact>,
    pub layout: &'a nvn::DescriptorLayout,
    pub graphics_request: Option<[u8; 32]>,
    pub rate_selector: nvn::graphics::rate_palette::Selector,
    pub runtime_directory: bool,
    pub banks: &'a Banks,
    pub windows: &'a [roots::Window],
    pub pointer_witness: &'a Option<Arc<crate::graphics::guest_memory::PointerWitness>>,
    pub hint_pointers: &'a [Option<u64>],
    pub material: &'a Arc<Material>,
    pub words: stages::RootWords,
    pub driver_patch: Option<(u64, u64)>,
    pub patch_first_group: bool,
    pub witnesses: &'a Arc<[DescriptorWitness]>,
    pub bank_plan: Option<crate::graphics::guest_shaders::banks::program::PacketPlan>,
}

impl<'a> From<&'a Recipe> for PacketInputs<'a> {
    fn from(recipe: &'a Recipe) -> Self {
        Self {
            source: &recipe.source,
            artifact: &recipe.artifact,
            layout: &recipe.layout,
            graphics_request: recipe.graphics_request,
            rate_selector: recipe.rate_selector,
            runtime_directory: recipe.runtime_directory,
            banks: &recipe.banks,
            windows: &recipe.windows,
            pointer_witness: &recipe.pointer_witness,
            hint_pointers: &recipe.hint_pointers,
            material: &recipe.material,
            words: recipe.words,
            driver_patch: recipe.driver_patch,
            patch_first_group: recipe.patch_first_group,
            witnesses: &recipe.witnesses,
            bank_plan: None,
        }
    }
}

impl PacketInputs<'_> {
    pub(super) fn omits_first_instance(&self) -> bool {
        self.artifact.stage != n::Stage::Compute && !self.artifact.interface.first_instance_constant
    }

    /// Logical GPU-produced C0 words still constrain late CPU selection.
    /// Native builtin lowering removes only their physical patch target.
    pub(super) fn physical_driver_patch(&self) -> Option<(u64, u64)> {
        self.driver_patch
            .filter(|&patch| patch != (0x644, 4) || self.artifact.interface.first_instance_constant)
    }
}
