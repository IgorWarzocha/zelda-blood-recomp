use super::Preparation;
use crate::{Error, PhysicalSlice, Pool, allocation::Buffer};

impl Preparation {
    /// A retained physical product can only be lent to its original device.
    pub fn owns_physical(&self, slice: &PhysicalSlice) -> bool {
        std::sync::Arc::ptr_eq(self.context(), &slice.span.buffer.ctx)
    }

    pub fn pool(&self, bytes: u64, cpu_visible: bool) -> Result<Pool, Error> {
        Buffer::pool(self.context(), bytes, cpu_visible).map(Pool)
    }

    pub fn constant(&self, bytes: &[u8]) -> Result<PhysicalSlice, Error> {
        Ok(PhysicalSlice::private(
            self.0.shader_data.capture(self.context(), bytes)?,
            false,
        ))
    }

    /// Immutable cached directories must not pin transient draw-root pages.
    /// The returned slice still owns its allocation through physical use.
    pub fn retained_constant(&self, bytes: &[u8]) -> Result<PhysicalSlice, Error> {
        Ok(PhysicalSlice::private(
            self.0.shader_data.capture_retained(self.context(), bytes)?,
            false,
        ))
    }

    pub fn prepare_shader_data(
        &self,
        len: usize,
        writable: bool,
        pool: Option<&crate::RecordingPool>,
        produce: impl FnOnce(u64, &mut [u8]) -> Result<(), Error> + Send + 'static,
    ) -> Result<PhysicalSlice, Error> {
        let span = self.0.shader_data.reserve(self.context(), len)?;
        let prepared = if let Some(pool) = pool {
            pool.data(span.clone(), produce)?
        } else {
            crate::program::shader_data::initialize(&span, produce)?;
            None
        };
        Ok(PhysicalSlice::prepared(span, writable, prepared))
    }

    pub fn capture_upload<E>(
        &self,
        len: usize,
        error: impl Fn(Error) -> E,
        fill: impl for<'a> FnOnce(&'a mut [std::mem::MaybeUninit<u8>]) -> Result<&'a [u8], E>,
    ) -> Result<PhysicalSlice, E> {
        self.0
            .uploads
            .fill(self.context(), len, error, fill)
            .map(|s| PhysicalSlice::private(s, false))
    }

    /// Retained GPU-patched lookup words must not pin transient invocation pages.
    /// Their actual reads/writes still enter ordinary native dependency ordering.
    pub fn retained_private_data(&self, bytes: &[u8]) -> Result<PhysicalSlice, Error> {
        Ok(PhysicalSlice::private(
            self.0.shader_data.capture_retained(self.context(), bytes)?,
            true,
        ))
    }

    pub fn private_data(&self, bytes: &[u8]) -> Result<PhysicalSlice, Error> {
        Ok(PhysicalSlice::private(
            self.0.shader_data.capture(self.context(), bytes)?,
            true,
        ))
    }

    /// Fresh, disjoint bytes for the owning indirect draw. Never publish a
    /// mapping, descriptor, host observer or retained-bank loan for them.
    pub fn draw_operand_data(&self, bytes: &[u8]) -> Result<PhysicalSlice, Error> {
        Ok(PhysicalSlice::draw_operand(
            self.0.shader_data.capture(self.context(), bytes)?,
        ))
    }

    /// Assign a lane only for an actual retained packet, never for prediction.
    pub fn fault_lane(&self, source: &[u8; 32]) -> Result<(u64, bool), Error> {
        self.0.fault.lane(source)
    }

    pub fn trace_fault_source(&self, source: &[u8; 32]) -> bool {
        self.0.fault.traced(source)
    }
}
