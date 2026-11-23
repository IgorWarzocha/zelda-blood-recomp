//! Translate original extents independently of the public entry inventory.
use super::{image::ImageWord, manifest::Module};
use lifter::native::{CodeSpace, Continuations, Procedure};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub struct Batch {
    pub roots: BTreeMap<u64, Procedure>,
    pub grouped: BTreeMap<u64, usize>,
}

impl Batch {
    pub fn plan(
        module: &Module,
        space: &CodeSpace<'_>,
        controls: &BTreeMap<u64, Continuations>,
        patches: &[ImageWord],
        selected: &BTreeSet<u64>,
    ) -> Result<Self, String> {
        let mut batch = Self::default();
        let mut previous = module.text[0];
        for p in &module.procedures {
            let first = module
                .entries
                .binary_search(&p.entry)
                .map_err(|_| format!("procedure {:#x} has no public entry", p.entry))?;
            if p.entry < previous || p.end <= p.entry || p.end > module.text[1] || p.end & 3 != 0 {
                return Err(format!(
                    "invalid procedure extent {:#x}..{:#x}",
                    p.entry, p.end
                ));
            }
            previous = p.end;
            let after = module.entries.partition_point(|&pc| pc < p.end);
            let entries = &module.entries[first..after];
            if !selected.is_empty() && entries.iter().any(|pc| !selected.contains(pc)) {
                continue;
            }
            let (_, fragment_end) = module.bounds(after - 1);
            let proof = if patches
                .iter()
                .any(|patch| (p.entry..fragment_end).contains(&patch.pc))
            {
                Err("image patch intersects a procedure fragment".into())
            } else {
                Procedure::prove(space, entries, p.end, fragment_end, controls)
            };
            match proof {
                Ok(owner) => {
                    eprintln!(
                        "procedure {:#x}..{:#x}: {} public entries, {} guarded edges, {} compared BR sites",
                        p.entry,
                        p.end,
                        entries.len(),
                        owner.seam_count(),
                        owner.compared_indirect_sites(),
                    );
                    batch.grouped.extend(owner.fragment_coverage());
                    batch.roots.insert(p.entry, owner);
                }
                Err(reason) => {
                    eprintln!(
                        "procedure {:#x}: retaining public fragments ({reason})",
                        p.entry
                    );
                }
            }
        }
        Ok(batch)
    }
}
