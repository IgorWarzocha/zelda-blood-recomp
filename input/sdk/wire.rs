use super::Error;
use memory::{AddressSpace, GuestAddr};

pub(super) fn read<const N: usize>(memory: &AddressSpace, address: u64) -> Result<[u8; N], Error> {
    let mut bytes = [0; N];
    memory.read(GuestAddr::new(address), &mut bytes)?;
    Ok(bytes)
}

pub(super) fn write(memory: &mut AddressSpace, address: u64, bytes: &[u8]) -> Result<(), Error> {
    memory.write(GuestAddr::new(address), bytes)?;
    Ok(())
}

pub(super) fn word(memory: &AddressSpace, address: u64) -> Result<u32, Error> {
    Ok(u32::from_le_bytes(read(memory, address)?))
}

pub(super) fn address(base: u64, offset: u64) -> Result<u64, Error> {
    base.checked_add(offset)
        .ok_or(Error::InvalidArgument("hid: guest address overflow"))
}

pub(super) fn pad_id() -> u32 {
    if crate::envset::value("OPERATION_MODE") == "handheld" {
        0x20
    } else {
        0
    }
}

pub(super) fn style_index() -> u32 {
    if pad_id() == 0x20 { 4 } else { 3 }
}

pub(super) fn handles(
    memory: &mut AddressSpace,
    out: u64,
    max: i32,
    id_ref: u64,
    base: u32,
    count: u32,
) -> Result<u64, Error> {
    let id = word(memory, id_ref)?;
    if out == 0 || max <= 0 || (id >= 8 && id != 0x10 && id != 0x20) {
        return Err(Error::InvalidArgument(
            "hid: invalid device handle arguments",
        ));
    }
    let count = count.min(max as u32);
    for index in 0..count {
        let handle = (base | id << 8) + (index << 16);
        write(
            memory,
            address(out, u64::from(index) * 4)?,
            &handle.to_le_bytes(),
        )?;
    }
    Ok(u64::from(count))
}
