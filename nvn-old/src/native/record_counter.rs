//! Capture counter addresses, not the values stored there at recording time.
use super::{Error, Runtime};
use crate::record::*;

impl Runtime {
    pub(super) fn record_counter(&self, name: &str, x: &[u64; 32]) -> Result<Option<Body>, Error> {
        Ok(Some(match name {
            "nvnCommandBufferResetCounter" => Body::ResetCounter(ResetCounter {
                counter_type: u64::from(x[1] as u32),
            }),
            "nvnCommandBufferReportCounter" => Body::ReportCounter(ReportCounter {
                counter_type: u64::from(x[1] as u32),
                address: GuestAddr::new(x[2]),
            }),
            "nvnCommandBufferReportValue" => Body::ClearBuf(ClearBuffer {
                address: GuestAddr::new(x[2]),
                size: 4,
                value: x[1] as u32,
            }),
            "nvnCommandBufferClearBuffer" => Body::ClearBuf(ClearBuffer {
                address: GuestAddr::new(x[1]),
                size: x[2],
                value: x[3] as u32,
            }),
            "nvnCommandBufferSetRenderEnable" => Body::RenderEnable(Flag { enabled: x[1] != 0 }),
            "nvnCommandBufferSetRenderEnableConditional" => Body::RenderCond(RenderCondition {
                compare: match x[1] as u32 {
                    0 => CounterCompare::Equal,
                    1 => CounterCompare::NotEqual,
                    _ => return Err(Error::Argument),
                },
                address: GuestAddr::new(x[2]),
            }),
            _ => return Ok(None),
        }))
    }
}
