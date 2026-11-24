//! Resource-free executable declarations supplied by original source/install
//! and sealed vertex input owners. Never type an unresolved image or sampler.
use super::*;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) enum SourceRecipe {
    Compute,
    Vertex { formats: [u8; 16], indirect: bool },
}

impl SourceRecipe {
    pub(super) fn exact(
        self,
        source: &n::Source,
        constant_binding_alignment: u64,
    ) -> Option<n::Specialization> {
        let analysis = source.analysis().ok()?;
        if !analysis.images.is_empty() {
            return None;
        }
        let mut spec = n::Specialization::default();
        // The bank owner only observes a patch class, not launch word values.
        // Direct and indirect compute preserve the same C0 consumer policy.
        let launch = match (self, analysis.program.stage) {
            (Self::Compute, n::Stage::Compute) => Launch::ComputeIndirect,
            (Self::Vertex { formats, indirect }, n::Stage::Vertex) => {
                let mut interface = GraphicsInterface::default();
                for (location, format) in formats.into_iter().enumerate() {
                    if format != 0 {
                        let format =
                            crate::graphics::guest_commands::vertex_format(u32::from(format))
                                .ok()?;
                        interface.attribute(location as u32, format);
                    }
                }
                spec.inputs = interface.inputs;
                if indirect {
                    Launch::GraphicsIndirect([0; 6])
                } else {
                    Launch::Graphics([0; 6])
                }
            }
            _ => return None,
        };
        let policy = banks::program::Program::new(&analysis).ok()?.policy;
        (spec.readonly_constant_banks, spec.qualified_constant_domain) =
            policy.project_aligned(launch, constant_binding_alignment);
        Some(spec)
    }
}
