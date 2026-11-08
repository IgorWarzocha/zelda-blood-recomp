//! Bounds-checked little-endian reads of an untrusted image.

pub(crate) fn read_u32(buf: &[u8], off: u64) -> Option<u32> {
    Some(u32::from_le_bytes(read_array(buf, off)?))
}

pub(crate) fn read_u64(buf: &[u8], off: u64) -> Option<u64> {
    Some(u64::from_le_bytes(read_array(buf, off)?))
}

pub(crate) fn read_i32(buf: &[u8], off: u64) -> Option<i32> {
    Some(i32::from_le_bytes(read_array(buf, off)?))
}

pub(crate) fn read_i64(buf: &[u8], off: u64) -> Option<i64> {
    Some(i64::from_le_bytes(read_array(buf, off)?))
}

pub(crate) fn write_u64(buf: &mut [u8], off: u64, value: u64) -> bool {
    let Some(start) = usize::try_from(off).ok() else {
        return false;
    };
    let Some(end) = start.checked_add(8) else {
        return false;
    };
    let Some(slot) = buf.get_mut(start..end) else {
        return false;
    };
    slot.copy_from_slice(&value.to_le_bytes());
    true
}

pub(crate) fn cstr(buf: &[u8], off: u64) -> Option<Vec<u8>> {
    let start = usize::try_from(off).ok()?;
    let rest = buf.get(start..)?;
    let end = rest.iter().position(|byte| *byte == 0)?;
    Some(rest[..end].to_vec())
}

fn read_array<const N: usize>(buf: &[u8], off: u64) -> Option<[u8; N]> {
    let start = usize::try_from(off).ok()?;
    let end = start.checked_add(N)?;
    let bytes = buf.get(start..end)?;
    let mut out = [0; N];
    out.copy_from_slice(bytes);
    Some(out)
}
