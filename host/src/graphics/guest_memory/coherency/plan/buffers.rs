//! Immutable CPU projection of one sealed native source. Image installations
//! and mapping changes retain this owner instead of rebuilding buffer inputs.
use super::*;

pub(super) struct Buffers {
    pub reads: Reads,
    pub writes: Arc<[CpuSpan]>,
    pub pools: Vec<u64>,
    pub trace: input_trace::Plan,
}

impl Buffers {
    pub fn new(
        pools: &crate::graphics::guest_memory::pool::Index,
        program: &nvn::Program,
        projected: &[nvn::CpuAccess],
        revision: u64,
    ) -> Result<Self, BootFault> {
        let mut reads = Vec::new();
        let mut writes = Vec::new();
        let mut trace = input_trace::Plan::default();
        let provenance = input_trace::Provenance::new(program);
        let mut owners = HashMap::<u64, Arc<Pool>>::new();
        for access in projected {
            let pool = match owners.entry(access.pool) {
                std::collections::hash_map::Entry::Occupied(owner) => owner.into_mut(),
                std::collections::hash_map::Entry::Vacant(owner) => {
                    owner.insert(pools.cpu_projection_owner(access)?)
                }
            };
            let (caller, end, lo) = (access.caller, access.caller + access.size, access.address);
            let hi = lo + access.size;
            trace
                .lineage
                .map(pool.serial, caller..end, lo, access.read, access.write);
            if access.read {
                reads.push((pool.clone(), lo..hi));
                if let Some(provenance) = &provenance {
                    trace.project(provenance, pool.serial, caller..end, lo);
                }
            }
            if access.write {
                if provenance.is_some() {
                    trace.write(pool.serial, lo..hi);
                }
                writes.push(CpuSpan {
                    pool: pool.clone(),
                    range: lo..hi,
                });
            }
        }
        if let Some(provenance) = provenance {
            trace.finish(provenance, revision);
        }
        coalesce_reads(&mut reads);
        coalesce(&mut writes);
        Ok(Self {
            reads,
            writes: writes.into(),
            pools: owners.into_keys().collect(),
            trace,
        })
    }

    pub fn with_image_writes(&self, mut images: Writes) -> Arc<[CpuSpan]> {
        if images.is_empty() {
            return self.writes.clone();
        }
        images.extend(self.writes.iter().map(|write| CpuSpan {
            pool: write.pool.clone(),
            range: write.range.clone(),
        }));
        // This union depends on the changed image footprint. Preserve the
        // exact non-overlapping writer set used by conditional preservation.
        coalesce(&mut images);
        images.into()
    }
}
