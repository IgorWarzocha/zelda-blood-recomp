use super::memory::u64_at;
use super::{Error, Outcome, Runtime};

impl Runtime {
    pub(super) fn queue(&mut self, name: &str, cpu: &mut cpu::Cpu) -> Result<Outcome, Error> {
        let x = cpu.x;
        match name {
            "nvnQueueBuilderSetDefaults" => {
                let device = self.read(x[0], 8)?;
                let mut bytes = vec![0; 64];
                bytes[..8].copy_from_slice(&device);
                for (offset, value) in [(16, 65536u64), (24, 262144), (32, 16384), (40, 4096)] {
                    bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
                }
                self.write(x[0], &bytes)?;
            }
            "nvnQueueBuilderSetDevice" => self.write(x[0], &x[1].to_le_bytes())?,
            "nvnQueueBuilderSetFlags" => self.write(
                x[0].checked_add(8).ok_or(Error::Argument)?,
                &(x[1] as u32).to_le_bytes(),
            )?,
            "nvnQueueBuilderSetCommandMemorySize"
            | "nvnQueueBuilderSetComputeMemorySize"
            | "nvnQueueBuilderSetControlMemorySize"
            | "nvnQueueBuilderSetCommandFlushThreshold" => {
                let offset = match name {
                    "nvnQueueBuilderSetCommandMemorySize" => 16,
                    "nvnQueueBuilderSetComputeMemorySize" => 24,
                    "nvnQueueBuilderSetControlMemorySize" => 32,
                    _ => 40,
                };
                self.write(
                    x[0].checked_add(offset).ok_or(Error::Argument)?,
                    &x[1].to_le_bytes(),
                )?;
            }
            "nvnQueueBuilderSetQueueMemory" => {
                self.write(
                    x[0].checked_add(48).ok_or(Error::Argument)?,
                    &x[1].to_le_bytes(),
                )?;
                self.write(
                    x[0].checked_add(56).ok_or(Error::Argument)?,
                    &x[2].to_le_bytes(),
                )?;
            }
            "nvnQueueBuilderGetQueueMemorySize" => {
                let bytes = self.read(x[0], 64)?;
                cpu.x[0] = u64_at(&bytes, 16)
                    .checked_add(u64_at(&bytes, 24))
                    .and_then(|n| n.checked_add(u64_at(&bytes, 32)))
                    .and_then(|n| n.checked_add(4095))
                    .ok_or(Error::Argument)?
                    & !4095;
            }
            "nvnQueueInitialize" => {
                self.reset_queue(x[0])?;
                let device = self.read(x[1], 8)?;
                let mut object = vec![0; 40];
                object[..4].copy_from_slice(b"QUEU");
                object[8..16].copy_from_slice(&device);
                self.write(x[0], &object)?;
                cpu.x[0] = 1;
            }
            "nvnQueueFinalize" => {
                self.finish_queue(x[0])?;
                self.reset_queue(x[0])?;
                self.write(x[0], &[0; 4])?;
            }
            "nvnQueueFlush" => {
                self.device_modes(x[0])?;
            }
            "nvnQueueFenceSync" => {
                let queue = self.read(x[0], 40)?;
                if &queue[..4] != b"QUEU" {
                    return Err(Error::Object(x[0]));
                }
                self.write(
                    x[1].checked_add(4).ok_or(Error::Argument)?,
                    &1u32.to_le_bytes(),
                )?;
                self.write(
                    x[1].checked_add(8).ok_or(Error::Argument)?,
                    &u64_at(&queue, 24).to_le_bytes(),
                )?;
            }
            "nvnSyncInitialize" => {
                self.write(x[0], &sync(0, 0))?;
                cpu.x[0] = 1;
            }
            "nvnSyncFinalize" => self.write(x[0], &[0; 4])?,
            "nvnSyncWait" | "nvnQueueWaitSync" => {
                let address = if name == "nvnSyncWait" { x[0] } else { x[1] };
                let bytes = self.read(address, 16)?;
                if &bytes[..4] != b"SYNC" {
                    return Err(Error::Object(address));
                }
                let fenced = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
                if !matches!(fenced, 0 | 1 | 3) {
                    return Err(Error::Argument);
                }
                let ticket = u64_at(&bytes, 8);
                if fenced != 0 && ticket > self.issued_ticket() {
                    return Err(Error::Argument);
                }
                let done = fenced != 0 && self.ticket_done(ticket);
                if name == "nvnQueueWaitSync" {
                    self.device_modes(x[0])?;
                    if fenced != 0 {
                        // A GPU queue wait must not park its submitting CPU.
                        // The real barrier owns a new tail ticket, so a later
                        // fence still waits for this producer and queue order.
                        self.enqueue_queue_wait(x[0], ticket)?;
                    }
                    cpu.x[0] = u64::from(fenced != 0);
                    return Ok(Outcome::Done);
                }
                if !done && fenced != 0 && x[1] != 0 {
                    return Ok(Outcome::Wait {
                        ticket,
                        timeout_ns: x[1],
                        success: 1,
                    });
                }
                cpu.x[0] = if name == "nvnSyncWait" {
                    if done { 0 } else { 2 }
                } else {
                    u64::from(done)
                };
            }
            _ => return Err(Error::Unsupported(name.into())),
        }
        Ok(Outcome::Done)
    }
}

pub(super) fn sync(fenced: u32, fence: u64) -> Vec<u8> {
    let mut bytes = b"SYNC".to_vec();
    bytes.extend_from_slice(&fenced.to_le_bytes());
    bytes.extend_from_slice(&fence.to_le_bytes());
    bytes
}
