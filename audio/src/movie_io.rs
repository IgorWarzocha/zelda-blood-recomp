//! Input and output buffer indexes. `ov_acquire_input` through `ov_release_output`.

use crate::movie::{Movie, Pending, Status, FLAG_EOS, INPUT_BUFFERS, OUTPUT_BUFFERS};
use crate::Error;

pub struct InputGrant {
    pub status: Status,
    pub index: i32,
    pub remaining: i32,
}

pub struct OutputGrant {
    pub status: Status,
    pub index: i32,
    pub time_us: i64,
    pub flags: u32,
    pub remaining: i32,
}

impl Movie {
    pub fn acquire_input(&mut self) -> Result<InputGrant, Error> {
        if !(self.started && !self.free_inputs.is_empty()) {
            return Ok(InputGrant {
                status: Status::NoInput,
                index: -1,
                remaining: 0,
            });
        }
        let index = self.free_inputs.remove(0);
        Ok(InputGrant {
            status: Status::Ok,
            index,
            remaining: self.free_inputs.len() as i32,
        })
    }

    pub fn input_mut(&mut self, index: i32) -> Option<&mut [u8]> {
        self.inputs.get_mut(index as usize).map(Vec::as_mut_slice)
    }

    pub fn send_input(
        &mut self,
        index: i32,
        offset: i32,
        size: i32,
        time_us: i64,
        flags: u32,
    ) -> Result<Status, Error> {
        if index < 0
            || index >= INPUT_BUFFERS as i32
            || offset < 0
            || size < 0
            || offset as i64 + size as i64
                > self
                    .inputs
                    .get(index as usize)
                    .map(|b| b.len())
                    .unwrap_or(0) as i64
        {
            return Ok(Status::Error);
        }
        if !self.started || self.pending.len() == INPUT_BUFFERS {
            return Ok(Status::Error);
        }
        if self.eos_in {
            self.free_inputs.push(index);
            return Ok(Status::Ok);
        }
        self.pending.push_back(Pending {
            index,
            offset,
            size,
            time_us,
            flags,
        });
        Ok(Status::Ok)
    }

    pub fn acquire_output(&mut self) -> Result<OutputGrant, Error> {
        let Some(frame) = self.ready.pop_front() else {
            return Ok(OutputGrant {
                status: Status::NoOutput,
                index: -1,
                time_us: 0,
                flags: 0,
                remaining: 0,
            });
        };
        Ok(OutputGrant {
            status: Status::Ok,
            index: frame.index,
            time_us: frame.time_us,
            flags: frame.flags,
            remaining: self.ready.len() as i32,
        })
    }

    pub fn release_output(&mut self, index: i32) -> Result<Status, Error> {
        if index < 0
            || index >= OUTPUT_BUFFERS as i32
            || !self.held.get(index as usize).copied().unwrap_or(false)
        {
            return Ok(Status::Error);
        }
        let queued = self
            .ready
            .iter()
            .chain(self.decoded.iter())
            .any(|frame| frame.index == index);
        if queued {
            return Ok(Status::Error);
        }
        self.held[index as usize] = false;
        Ok(Status::Ok)
    }

    pub fn output(&self, index: i32) -> Option<&[u8]> {
        let bytes = *self.output_bytes.get(index as usize)?;
        self.outputs
            .get(index as usize)
            .map(|buf| &buf[..bytes.max(0) as usize])
    }
}

pub fn eos(flags: u32) -> bool {
    flags & FLAG_EOS != 0
}
