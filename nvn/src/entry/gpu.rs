//! Which GPU may receive a guest submit, present, or finish.
//!
//! The render target is a discrete Radeon RX 9070 XT on amdgpu, the kernel
//! device RADV drives. PCI id `1002:7550` is Navi 48. pci.ids also uses that
//! id for the RX 9070 and the 9070 GRE; the id does not split those boards.
//!
//! The CPU's integrated graphics function, PCI `00:02.0`, is not a render target.

use super::error::Error;

/// AMD PCI vendor.
pub const AMD: u32 = 0x1002;

/// Navi 48. The RX 9070 XT uses this device id.
pub const NAVI48: u32 = 0x7550;

/// PCI bus address of one display device. Domain is not part of the decision.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PciSlot {
    pub bus: u8,
    pub device: u8,
    pub function: u8,
}

impl PciSlot {
    /// CPU graphics uses function `00:02.0`.
    pub const fn integrated(self) -> bool {
        self.bus == 0 && self.device == 2 && self.function == 0
    }
}

/// Kernel driver bound to the device. RADV submits through amdgpu.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum KernelDriver {
    Amdgpu,
    Other,
}

/// One display device observed by the caller.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Gpu {
    pub vendor: u32,
    pub device: u32,
    pub slot: PciSlot,
    pub driver: KernelDriver,
}

/// Accept a discrete Radeon RX 9070 XT on amdgpu.
pub fn accept(gpu: &Gpu) -> Result<(), Error> {
    if gpu.slot.integrated() {
        return Err(Error::IntegratedGpu);
    }
    if gpu.vendor == AMD && gpu.device == NAVI48 && gpu.driver == KernelDriver::Amdgpu {
        Ok(())
    } else {
        Err(Error::NotTargetGpu)
    }
}
