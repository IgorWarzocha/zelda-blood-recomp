use crate::{active, fault::BootFault};
use memory::GuestAddr;

pub(super) fn read<const N: usize>(cpu: &mut cpu::Cpu, addr: u64) -> Result<[u8; N], BootFault> {
    crate::graphics::admit_cpu_ranges(cpu, &[(addr, N as u64)])?;
    active::with_space(|space| {
        let mut bytes = [0; N];
        space.read(GuestAddr::new(addr), &mut bytes)?;
        Ok(bytes)
    })
    .map_err(|detail| BootFault::Memory { detail })
}

pub(super) fn writable(addr: u64, size: u64) -> Result<(), BootFault> {
    active::with_space(|space| {
        if space.writable(GuestAddr::new(addr), size) {
            Ok(())
        } else {
            Err(memory::Error::NotWritable { addr, size })
        }
    })
    .map_err(|detail| BootFault::Memory { detail })
}

pub(super) fn write(cpu: &mut cpu::Cpu, addr: u64, bytes: &[u8]) -> Result<(), BootFault> {
    crate::graphics::admit_cpu_write_ranges(cpu, &[(addr, bytes.len() as u64)])?;
    active::with_space(|space| space.write(GuestAddr::new(addr), bytes))
        .map_err(|detail| BootFault::Memory { detail })
}

pub(super) fn uid(cpu: &mut cpu::Cpu, addr: u64) -> Result<ipc::system::Uid, BootFault> {
    Ok(ipc::system::Uid::from_bytes(read(cpu, addr)?))
}

pub(super) fn user(cpu: &mut cpu::Cpu, addr: u64) -> Result<ipc::system::UserHandle, BootFault> {
    let bytes = read::<24>(cpu, addr)?;
    Ok(ipc::system::UserHandle {
        uid: ipc::system::Uid::from_bytes(bytes[..16].try_into().unwrap()),
        token: u64::from_le_bytes(bytes[16..].try_into().unwrap()),
    })
}
