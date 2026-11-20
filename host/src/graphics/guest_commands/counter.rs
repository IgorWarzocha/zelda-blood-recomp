//! NVN timestamp selectors are GPU execution markers in the guest counter
//! domain. Timestamp resets do not reset or sample the device clock.
use super::{BootFault, Call, fault};
use nvn::{Device, Recording};

pub(super) enum Counter {
    Samples(Option<u64>),
    ResetTimestamp,
    Timestamp { address: u64, top: bool },
}

impl Counter {
    pub fn command_bytes(&self) -> u64 {
        match self {
            Self::ResetTimestamp | Self::Samples(None) => 16,
            Self::Timestamp { .. } | Self::Samples(Some(_)) => 24,
        }
    }

    pub fn decode(call: &Call<'_>, name: &str) -> Result<Option<Self>, BootFault> {
        let [_, selector, address, ..] = call.cpu.x;
        let selector = selector as u32;
        Ok(Some(match name {
            "nvnCommandBufferResetCounter" => match selector {
                0 | 16 => Self::ResetTimestamp,
                1 => Self::Samples(None),
                _ => {
                    return Err(fault((
                        "NVN graphics counter reset is not qualified",
                        selector,
                    )));
                }
            },
            "nvnCommandBufferReportCounter" => {
                if !matches!(selector, 0 | 1 | 16) {
                    return Err(fault((
                        "NVN graphics counter report is not qualified",
                        selector,
                    )));
                }
                if address % 16 != 0 {
                    return Err(fault(("unaligned NVN timestamp report", address)));
                }
                if selector == 1 {
                    Self::Samples(Some(address))
                } else {
                    Self::Timestamp {
                        address,
                        top: selector == 16,
                    }
                }
            }
            _ => return Ok(None),
        }))
    }

    pub fn record(self, device: &Device, list: &mut Option<Recording>) -> Result<(), BootFault> {
        if matches!(self, Self::Samples(_)) {
            return Err(fault("sample counter requires logical queue"));
        }
        if let Self::Timestamp { address, top } = self {
            let target = device.binding(address, 16).map_err(fault)?;
            let list = list.get_or_insert_with(|| device.begin_recording());
            device
                .record(list, |recorder| recorder.report_timestamp(&target, top))
                .map_err(fault)?;
        }
        Ok(())
    }
}
