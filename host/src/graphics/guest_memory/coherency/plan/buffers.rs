//! Immutable CPU projection of one sealed native source. Image installations
//! and mapping changes retain this owner instead of rebuilding buffer inputs.
use super::*;

pub(super) struct Buffers {
    pub reads: Reads,
    pub writes: Arc<[CpuSpan]>,
    pub pools: Vec<u64>,
}

impl Buffers {
    pub fn new(
        pools: &crate::graphics::guest_memory::pool::Index,
        inputs: &nvn::CpuInputs,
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
