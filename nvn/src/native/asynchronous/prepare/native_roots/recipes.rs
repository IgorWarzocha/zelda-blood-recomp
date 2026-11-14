//! Packet-local immutable recipe expansion. Never cache pointer or ownership verdicts.
use super::*;
use std::{collections::HashMap, sync::Arc};

#[derive(Default)]
pub(in crate::native::asynchronous::prepare) struct Recipes {
    entries: HashMap<(usize, usize, [u64; 18]), Arc<Expanded>>,
    sources: Vec<Arc<n::Source>>,
}
pub(in crate::native::asynchronous::prepare) struct Expanded {
    pub roots: Vec<n::GlobalRoot>,
    pub missing: Vec<n::GlobalRoot>,
}
impl Recipes {
    pub fn get(
        &mut self,
        source: &Arc<n::Source>,
        stage: usize,
        uniforms: &[Range; 18],
    ) -> Result<Arc<Expanded>, Error> {
        let analysis = source.analysis().map_err(|_| Error::Argument)?;
        let mut banks = [0; 18];
        banks[0] = if analysis.program.stage == n::Stage::Compute {
            0x800
        } else {
            0x1000
        };
        banks[1] = u64::from(analysis.program.constants_bytes);
        for bank in 3..=17 {
            banks[bank] = uniforms[bank - 3].size;
        }
        if stage != 2 {
            banks[17] = 256;
        }
        let key = (Arc::as_ptr(source) as usize, stage, banks);
        if let Some(expanded) = self.entries.get(&key) {
            return Ok(expanded.clone());
        }
        let mut roots = analysis.global_roots.clone();
        let mut missing = Vec::new();
        for indexed in &analysis.indexed_global_roots {
            if indexed.stride == 0 || indexed.byte >= indexed.stride {
                return Err(Error::Argument.context("native indexed root congruence"));
            }
            let bytes = match indexed.bank {
                0 if analysis.program.stage == n::Stage::Compute => 0x800,
                0 => 0x1000,
                1 => u64::from(analysis.program.constants_bytes),
                17 if stage != 2 => 256,
                3..=17 => banks[usize::from(indexed.bank)],
                _ => 0,
            };
            let mut byte = u64::from(indexed.byte);
            let mut expanded = false;
            while byte.checked_add(8).is_some_and(|end| end <= bytes) {
                expanded = true;
                roots.push(n::GlobalRoot {
                    instruction: indexed.instruction,
                    bank: indexed.bank,
                    byte: u32::try_from(byte).map_err(|_| Error::Argument)?,
                    access: indexed.access,
                    path: indexed.path,
                    extent: indexed.extent.clone(),
                });
                byte = byte
                    .checked_add(u64::from(indexed.stride))
                    .ok_or(Error::Argument)?;
            }
            if !expanded {
                missing.push(n::GlobalRoot {
                    instruction: indexed.instruction,
                    bank: indexed.bank,
                    byte: indexed.byte,
                    access: indexed.access,
                    path: indexed.path,
                    extent: indexed.extent.clone(),
                });
            }
        }
        roots.sort_unstable_by_key(|root| {
            (
                root.instruction,
                root.bank,
                root.byte,
                root.access,
                root.path.depth,
                root.path.offsets,
            )
        });
        roots.dedup();
        let expanded = Arc::new(Expanded { roots, missing });
        self.sources.push(source.clone());
        self.entries.insert(key, expanded.clone());
        Ok(expanded)
    }
}
