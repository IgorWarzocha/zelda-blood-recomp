use super::*;
use shader::{Stage, archive::SourceInventory};

/// Ready original products for the default-rate independent GPL domain.
/// Numeric attachment variants and full render/link states are separate work.
#[derive(Debug, Default, Deserialize, Serialize)]
pub struct ArchiveLibraries {
    candidates: Vec<[u8; 32]>,
    pub coupled: usize,
    pub exports_rate: usize,
    pub noncanonical_vertex: usize,
}

impl ArchiveLibraries {
    pub fn candidates(&self) -> &[[u8; 32]] {
        &self.candidates
    }

    pub(super) fn original(
        &mut self,
        id: [u8; 32],
        artifact: &n::Artifact,
        independent: &HashSet<[u8; 32]>,
        canonical_vertex: bool,
    ) {
        if !independent.contains(&id) {
            self.coupled += 1;
        } else if artifact.interface.writes_shading_rate {
            self.exports_rate += 1;
        } else if artifact.stage == n::Stage::Vertex && !canonical_vertex {
            self.noncanonical_vertex += 1;
        } else {
            self.candidates.push(id);
        }
    }

    pub(super) fn finish(&mut self) {
        self.candidates.sort_unstable();
    }

    pub(super) fn is_accounted(&self, graphics_products: usize) -> bool {
        self.candidates
            .len()
            .checked_add(self.coupled)
            .and_then(|count| count.checked_add(self.exports_rate))
            .and_then(|count| count.checked_add(self.noncanonical_vertex))
            == Some(graphics_products)
            && self.candidates.windows(2).all(|pair| pair[0] < pair[1])
    }
}

pub(super) fn independent_sources(inventory: &SourceInventory) -> HashSet<[u8; 32]> {
    let mut independent = HashSet::new();
    for program in &inventory.programs {
        let mut pre_raster = program
            .stages
            .iter()
            .filter(|stage| !matches!(stage.stage, Stage::Fragment | Stage::Compute));
        if let Some(first) = pre_raster.next()
            && matches!(first.stage, Stage::Vertex | Stage::Mesh)
            && pre_raster.next().is_none()
        {
            independent.insert(first.source);
        }
        independent.extend(
            program
                .stages
                .iter()
                .filter(|stage| stage.stage == Stage::Fragment)
                .map(|stage| stage.source),
        );
    }
    independent
}
