//! The original pre-depth draw's admitted C3 prefix.
use crate::{
    Device, Error, PhysicalSlice, Program,
    allocation::{Buffer, Span},
    commands::{CopyOrigin, Op},
    readback::{DiagnosticReadback, Release},
};
use std::sync::Arc;

pub const WORLD_DEPTH_C3_BYTES: u64 = 176;

pub struct WorldDepthRead(Arc<Buffer>);

impl WorldDepthRead {
    pub fn compile(device: &Device, source: &PhysicalSlice) -> Result<(Program, Self), Error> {
        if source.size() != WORLD_DEPTH_C3_BYTES || source.span.offset % 4 != 0 {
            return Err(Error::Invalid("invalid pre-depth C3 prefix"));
        }
        let stage = Buffer::readback(device.context(), WORLD_DEPTH_C3_BYTES)?;
        let program = device.compile(|r| {
            r.attach(source, true, false, false)?;
            let dst = Span {
                buffer: stage.clone(),
                offset: 0,
                len: WORLD_DEPTH_C3_BYTES,
            };
            r.ops.push(Op::Copy {
                origin: CopyOrigin::Helper,
                src: source.span.clone(),
                dst: dst.clone(),
            });
            r.ops.push(Op::HostRead(Release::Diagnostic(dst)));
            Ok(())
        })?;
        Ok((program, Self(stage)))
    }

    /// # Safety
    /// The exact pre-depth copy must be in the completed, fault-validated
    /// prefix of the same queue. The caller must retain the original frame join.
    pub unsafe fn with_completed_bytes<T>(
        &self,
        consume: impl FnOnce(&[u8]) -> T,
    ) -> Result<T, Error> {
        let data = DiagnosticReadback::map(&self.0)?;
        Ok(consume(data.bytes()))
    }
}
