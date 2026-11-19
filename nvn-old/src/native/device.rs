//! NVN's fixed device-property ABI from the working runtime. Optional unknown
//! selectors fail rather than inheriting a neighbouring property's answer.
use super::memory::CpuMemory;
use super::{Error, Outcome, Runtime};

impl Runtime {
    pub(super) fn device(&mut self, name: &str, cpu: &mut cpu::Cpu) -> Result<Outcome, Error> {
        let x = cpu.x;
        match name {
            "nvnDeviceFinalizeCommandHandle" => {
                self.shared
                    .recordings
                    .retire(crate::CommandHandle::new(x[1]))
                    .map_err(Error::Recording)?;
                self.retire_texture_candidates()?;
            }
            "nvnDeviceSetWindowOriginMode" | "nvnDeviceSetDepthMode" => {
                if x[1] > 1 {
                    return Err(Error::Argument);
                }
                let device = self.read(x[0], 16)?;
                if &device[..4] != b"DEV\0" {
                    return Err(Error::Object(x[0]));
                }
                let offset = if name == "nvnDeviceSetWindowOriginMode" {
                    8
                } else {
                    12
                };
                self.write(
                    x[0].checked_add(offset).ok_or(Error::Argument)?,
                    &(x[1] as u32).to_le_bytes(),
                )?;
            }
            "nvnDeviceGetWindowOriginMode" | "nvnDeviceGetDepthMode" | "nvnDeviceGetFlags" => {
                let offset = match name {
                    "nvnDeviceGetFlags" => 4,
                    "nvnDeviceGetWindowOriginMode" => 8,
                    _ => 12,
                };
                let device = self.read(x[0], 16)?;
                if &device[..4] != b"DEV\0" {
                    return Err(Error::Object(x[0]));
                }
                cpu.x[0] = u64::from(u32::from_le_bytes(
                    device[offset..offset + 4].try_into().unwrap(),
                ));
            }
            "nvnDeviceInstallDebugCallback" => {
                self.write(
                    x[0].checked_add(16).ok_or(Error::Argument)?,
                    &(if x[3] & 255 != 0 { x[1] } else { 0 }).to_le_bytes(),
                )?;
                self.write(
                    x[0].checked_add(24).ok_or(Error::Argument)?,
                    &x[2].to_le_bytes(),
                )?;
            }
            "nvnDeviceGetInteger" => {
                get_integer(&CpuMemory(&self.shared.memory), cpu)?;
            }
            "nvnDeviceRegisterFastClearColor"
            | "nvnDeviceRegisterFastClearColori"
            | "nvnDeviceRegisterFastClearColorui"
            | "nvnDeviceRegisterFastClearDepth" => cpu.x[0] = 0,
            _ => return self.object(name, cpu),
        }
        Ok(Outcome::Done)
    }

    pub(super) fn device_modes(&self, queue: u64) -> Result<(bool, bool), Error> {
        let queue_bytes = self.read(queue, 16)?;
        if &queue_bytes[..4] != b"QUEU" {
            return Err(Error::Object(queue));
        }
        let address = super::memory::u64_at(&queue_bytes, 8);
        let device = self.read(address, 16)?;
        if &device[..4] != b"DEV\0" {
            return Err(Error::Object(address));
        }
        let origin = u32::from_le_bytes(device[8..12].try_into().unwrap());
        let depth = u32::from_le_bytes(device[12..16].try_into().unwrap());
        if origin > 1 || depth > 1 {
            return Err(Error::Argument);
        }
        Ok((origin == 1, depth == 0))
    }
}

pub(super) fn get_integer(memory: &CpuMemory<'_>, cpu: &cpu::Cpu) -> Result<(), Error> {
    const VALUES: &[i32] = &[
        231, 40, 14, 65536, 256, 8, 16, 4, 16, 32, 16, 4, 4, 4, 16, 32, 32, 256, 256, 4, 8, 512,
        256, 2, 256, 4096, 131072, 16, 1536, 1024, 64, 1536, 65535, 65535, 65535, 8, 1048576, 4096,
        16, 4096, 1, 1, 1, 262144, 15, 2048, 1, 1, 14, 5, 1, 8, 8, 4, 32, 128, 32, 128, 65536, 1,
        4, 16384, 134217728, 2048, 16384, 16384, 1, 1, 1, 1, 5, 1, 1, 1, 1, 1, 1, 16, 1024, 32,
        4096, 65536, 65536, 256, 16384, 262144, 4096, 1, 4, 2, 0, 4096, 16384, 4096, 128,
    ];
    let selector = usize::try_from(cpu.x[1]).map_err(|_| Error::Argument)?;
    let value = if selector == 0x67 {
        256
    } else {
        *VALUES
            .get(selector)
            .ok_or_else(|| Error::Unsupported(format!("NVN device property {selector:#x}")))?
    };
    memory.write(cpu.x[2], &value.to_le_bytes())
}
