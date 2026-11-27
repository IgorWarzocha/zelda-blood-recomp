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
        inputs: &nvn::CpuInputs,
        revision: u64,
    ) -> Result<Self, BootFault> {
        // Receipts are in original caller order, including on a fault.
        let owners: Vec<_> = inputs
            .owners()
            .iter()
            .map(|receipt| pools.cpu_projection_owner(receipt))
            .collect::<Result<_, _>>()?;
        let reads = inputs
            .reads()
            .iter()
            .map(|span| (owners[span.pool].clone(), span.range.clone()))
            .collect();
        let writes = inputs
            .writes()
            .iter()
            .map(|span| CpuSpan {
                pool: owners[span.pool].clone(),
                range: span.range.clone(),
            })
            .collect();
        Ok(Self {
            reads,
            writes,
            pools: owners.iter().map(|pool| pool.serial).collect(),
            trace: Self::trace(program, inputs, &owners, revision),
        })
    }

    fn trace(
        program: &nvn::Program,
        inputs: &nvn::CpuInputs,
        owners: &[Arc<Pool>],
        revision: u64,
    ) -> input_trace::Plan {
        let mut trace = input_trace::Plan::default();
        let provenance = input_trace::Provenance::new(program);
        for access in inputs.lineage() {
            let serial = owners[access.pool].serial;
            let (caller, end, lo) = (access.caller, access.caller + access.size, access.address);
            trace
                .lineage
                .map(serial, caller..end, lo, access.read, access.write);
            if let Some(provenance) = &provenance {
                if access.read {
                    trace.project(provenance, serial, caller..end, lo);
                }
                if access.write {
                    trace.write(serial, lo..lo + access.size);
                }
            }
        }
        if let Some(provenance) = provenance {
            trace.finish(provenance, revision);
        }
        trace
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
