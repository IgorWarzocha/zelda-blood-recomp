use crate::{active, fault::BootFault};
use memory::GuestAddr;

pub(super) fn read<const N: usize>(addr: u64) -> Result<[u8; N], BootFault> {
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

pub(super) fn write(addr: u64, bytes: &[u8]) -> Result<(), BootFault> {
    active::with_space(|space| space.write(GuestAddr::new(addr), bytes))
        .map_err(|detail| BootFault::Memory { detail })
}

pub(super) fn uid(addr: u64) -> Result<ipc::system::Uid, BootFault> {
    Ok(ipc::system::Uid::from_bytes(read(addr)?))
}

pub(super) fn user(addr: u64) -> Result<ipc::system::UserHandle, BootFault> {
    let bytes = read::<24>(addr)?;
    Ok(ipc::system::UserHandle {
        uid: ipc::system::Uid::from_bytes(bytes[..16].try_into().unwrap()),
        token: u64::from_le_bytes(bytes[16..].try_into().unwrap()),
    })
}
