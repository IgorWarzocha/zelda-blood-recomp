//! Image-pool size replies from `runtime/ov_codec.c`.

use crate::Error;

/// One page. The pictures live in host memory, not in these buffers.
pub const PAGE: u64 = 0x1000;

pub fn calculate(size: &mut u64, align: &mut u64) {
    *size = PAGE;
    *align = PAGE;
}

/// Preference stores width-1 and height-1 at +8 and +10. The pool stores them plus one.
pub fn init_pool(pool: &mut [u8], preference: &[u8]) -> Result<(), Error> {
    if pool.len() < 0x24 || preference.len() < 12 {
        return Err(Error::Fatal("codec: image pool preference"));
    }
    let width = u16::from_le_bytes([preference[8], preference[9]]).wrapping_add(1);
    let height = u16::from_le_bytes([preference[10], preference[11]]).wrapping_add(1);
    pool[0x20..0x22].copy_from_slice(&width.to_le_bytes());
    pool[0x22..0x24].copy_from_slice(&height.to_le_bytes());
    Ok(())
}

/// The no-mode overload zeros 24 bytes and does not write width or height.
pub fn init_pool_nomode(pool: &mut [u8]) -> Result<(), Error> {
    if pool.len() < 24 {
        return Err(Error::Fatal("codec: image pool"));
    }
    pool[..24].fill(0);
    Ok(())
}

pub fn native_image_handle() -> u64 {
    0
}

pub fn video_initialize() -> u64 {
    0
}

pub fn video_finalize() -> u64 {
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pool_dimensions_are_one_past_the_preference() {
        let mut size = 0;
        let mut align = 0;
        calculate(&mut size, &mut align);
        assert_eq!((size, align), (PAGE, PAGE));
        let mut preference = [0u8; 12];
        preference[8..10].copy_from_slice(&1919u16.to_le_bytes());
        preference[10..12].copy_from_slice(&1079u16.to_le_bytes());
        let mut pool = [0xABu8; 0x24];
        init_pool(&mut pool, &preference).unwrap();
        assert_eq!(u16::from_le_bytes([pool[0x20], pool[0x21]]), 1920);
        assert_eq!(u16::from_le_bytes([pool[0x22], pool[0x23]]), 1080);
        let mut small = [1u8; 24];
        init_pool_nomode(&mut small).unwrap();
        assert_eq!(small, [0; 24]);
        assert_eq!(native_image_handle(), 0);
    }
}
