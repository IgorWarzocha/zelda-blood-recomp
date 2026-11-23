//! Root replacement is optional; opaque to NVN and constrained to the original
//! graphics root slot and byte extent. The host owns the shader directory ABI.
use crate::{Error, PhysicalSlice, Preparation};

pub trait ReadonlyStorageStage: Send + Sync {
    fn candidates(&self) -> &[PhysicalSlice];
    fn slot(&self) -> usize;
    fn original_root(&self) -> u64;
    fn replace(
        &self,
        device: &Preparation,
        original: &PhysicalSlice,
        captured: &PhysicalSlice,
    ) -> Result<(u64, Vec<PhysicalSlice>), Error>;
}
