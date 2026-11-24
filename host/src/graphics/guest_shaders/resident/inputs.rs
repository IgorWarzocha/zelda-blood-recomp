//! A materialization borrow over one admitted invocation, independent of recipe retention.
use super::*;

/// Original operands of one captured invocation. A procedure can renew one
/// component without changing the identity of the other two. None of these
/// owners prove current descriptor eligibility, byte authority or mappings.
#[derive(Clone)]
pub(in crate::graphics::guest_shaders) struct Operands {
    pub banks: Arc<Banks>,
    pub windows: Arc<[roots::Window]>,
    pub hints: Arc<[Option<u64>]>,
}

impl Operands {
    pub fn admit_banks(prior: Option<&Arc<Banks>>, mut banks: Banks, mut slots: u32) -> Arc<Banks> {
        if let Some(prior) = prior {
            let mut changed = false;
            while slots != 0 {
                let slot = slots.trailing_zeros() as usize;
                slots &= slots - 1;
                let old = &prior.banks[slot];
                let new = &mut banks.banks[slot];
                if old.same_value(new) {
                    if matches!(old, Bank::Bytes(_)) {
                        *new = old.clone();
                    }
                } else {
                    changed = true;
                }
            }
            if changed {
                Arc::new(banks)
            } else {
                prior.clone()
            }
        } else {
            Arc::new(banks)
        }
    }
}

pub(in crate::graphics::guest_shaders) struct PacketInputs<'a> {
    pub source: &'a Arc<n::Source>,
    pub analysis: &'a Arc<n::Analysis>,
    pub artifact: &'a Arc<n::Artifact>,
    pub layout: &'a nvn::DescriptorLayout,
    pub graphics_request: Option<[u8; 32]>,
    pub rate_selector: nvn::graphics::rate_palette::Selector,
    pub runtime_directory: bool,
    pub operands: &'a Operands,
    pub pointer_witness: &'a Option<Arc<crate::graphics::guest_memory::PointerWitness>>,
    pub material: &'a Arc<Material>,
    pub words: stages::RootWords,
    pub driver_patch: Option<(u64, u64)>,
    pub patch_first_group: bool,
    pub witnesses: &'a Arc<[DescriptorWitness]>,
    pub bank_plan: Option<crate::graphics::guest_shaders::banks::program::PacketPlan>,
}

impl PacketInputs<'_> {
    pub(super) fn omits_first_instance(&self) -> bool {
        self.artifact.stage != n::Stage::Compute && !self.artifact.interface.first_instance_constant
    }

    /// Physical mirrors may omit source-proved unused or builtin-supplied words.
    /// The logical driver patch still excludes GPU-produced values from CPU selectors.
    pub(super) fn driver_copy_words(
        &self,
        diagnostic: bool,
        scene: Result<Option<n::ScenePostprocessStage>, ()>,
        analysis: Option<&n::Analysis>,
    ) -> u8 {
        let Some((offset, size)) = self.driver_patch else {
            return 0;
        };
        let full = match (offset, size) {
            (4, 12) if self.artifact.stage == n::Stage::Compute => {
                match scene {
                    Ok(Some(stage)) if !scene::uses_indirect_driver_header(stage) => return 0,
                    Ok(Some(_)) | Err(_) => return 0b111,
                    Ok(None) => {}
                }
                // A capture trigger can appear after packet publication.
                if self.dispatch_snapshot_configured() {
                    return 0b111;
                }
                0b111
            }
            (0x8e0, 12) => 0b111,
            (0x8e0, 20) => 0b1111,
            (0x644, 4) => return u8::from(self.artifact.interface.first_instance_constant),
            _ => return u8::MAX,
        };
        if diagnostic {
            return full;
        }
        // The original stage template already owns source analysis. Publication
        // lends it only after source/artifact interface compatibility, without
        // a readiness probe, decode lookup or repeated interface comparison.
        analysis.map_or(full, |analysis| {
            let words = if offset == 4 {
                analysis.compute_group_reads
            } else {
                analysis.mesh_group_reads
            };
            words & full
        })
    }

    pub(super) fn dispatch_snapshot_configured(&self) -> bool {
        static CONFIGURED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *CONFIGURED.get_or_init(|| {
            std::env::var_os("ZELDA_NVN_PASS12_TRIGGER").is_some()
                || std::env::var_os("ZELDA_NVN_PASS13_TRIGGER").is_some()
        })
    }

    pub(super) fn physical_driver_patch(&self, words: u8) -> Option<(u64, u64)> {
        self.driver_patch.filter(|_| words != 0)
    }
}
