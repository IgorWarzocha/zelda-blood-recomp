//! Little-endian field reads for effect and routing records.

use crate::Error;

fn take<const N: usize>(bytes: &[u8], at: usize) -> Result<[u8; N], Error> {
    let Some(slice) = bytes.get(at..at + N) else {
        return Err(Error::Rejected("audio record is short"));
    };
    let mut out = [0; N];
    out.copy_from_slice(slice);
    Ok(out)
}

pub fn u16_at(bytes: &[u8], at: usize) -> Result<u16, Error> {
    Ok(u16::from_le_bytes(take(bytes, at)?))
}

pub fn i16_at(bytes: &[u8], at: usize) -> Result<i16, Error> {
    Ok(i16::from_le_bytes(take(bytes, at)?))
}

pub fn u32_at(bytes: &[u8], at: usize) -> Result<u32, Error> {
    Ok(u32::from_le_bytes(take(bytes, at)?))
}

pub fn u64_at(bytes: &[u8], at: usize) -> Result<u64, Error> {
    Ok(u64::from_le_bytes(take(bytes, at)?))
}

pub fn i32_at(bytes: &[u8], at: usize) -> Result<i32, Error> {
    Ok(i32::from_le_bytes(take(bytes, at)?))
}

pub fn f32_at(bytes: &[u8], at: usize) -> Result<f32, Error> {
    Ok(f32::from_le_bytes(take(bytes, at)?))
}

#[cfg(test)]
mod tests {
    use super::u16_at;

    #[test]
    fn reads_little_endian() {
        assert_eq!(u16_at(&[0x34, 0x12], 0).unwrap(), 0x1234);
    }
}
