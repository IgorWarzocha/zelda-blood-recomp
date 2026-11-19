//! Transfer operands become native list inputs, not guest pointers to reread.
use super::{BootFault, Call, add, fault};

pub(super) enum Transfer {
    Copy {
        source: u64,
        destination: u64,
        size: u64,
    },
    Fill {
        destination: u64,
        size: u64,
        word: u32,
    },
    Upload {
        destination: u64,
        bytes: Vec<u8>,
    },
    Barrier,
}

impl Transfer {
    pub(super) fn decode(call: &Call<'_>, name: &str) -> Result<Option<Self>, BootFault> {
        let x = call.cpu.x;
        Ok(Some(match name {
            "nvnCommandBufferCopyBufferToBuffer" => Self::Copy {
                source: x[1],
                destination: x[2],
                size: x[3],
            },
            "nvnCommandBufferClearBuffer" => Self::Fill {
                destination: x[1],
                size: x[2],
                word: x[3] as u32,
            },
            "nvnCommandBufferReportValue" => Self::Fill {
                destination: x[2],
                size: 4,
                word: x[1] as u32,
            },
            "nvnCommandBufferBarrier" => Self::Barrier,
            "nvnCommandBufferUpdateUniformBuffer" => {
                if x[4] > (16 << 20) || add(x[3], x[4])? > x[2] {
                    return Err(fault("invalid uniform buffer update range"));
                }
                Self::Upload {
                    destination: add(x[1], x[3])?,
                    bytes: if x[4] == 0 {
                        Vec::new()
                    } else {
                        call.read(x[5], x[4] as usize)?
                    },
                }
            }
            _ => return Ok(None),
        }))
    }

    pub(super) fn encode(&self, recorder: &mut nvn::Recorder<'_>) -> Result<(), nvn::Error> {
        match self {
            &Self::Copy {
                source,
                destination,
                size,
            } => recorder.copy_buffer(source, destination, size),
            &Self::Fill {
                destination,
                size,
                word,
            } => recorder.clear_buffer(destination, size, word),
            Self::Upload { destination, bytes } => recorder.upload(*destination, bytes),
            Self::Barrier => {
                recorder.barrier();
                Ok(())
            }
        }
    }
}
