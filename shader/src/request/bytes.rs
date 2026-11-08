//! Little-endian reads and fixed magics inside an NVN control section.

pub(crate) fn is_nvn2(control: &[u8]) -> bool {
    u32_at(control, 0) == 0x9876_1234 && u32_at(control, 4) == 0xc9
}

pub(crate) fn magic_at(control: &[u8], at: usize, magic: &[u8]) -> bool {
    control.get(at..at + magic.len()) == Some(magic)
}

pub(crate) fn u32_at(bytes: &[u8], at: usize) -> u32 {
    let Some(chunk) = bytes.get(at..at + 4) else {
        return 0;
    };
    u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]])
}

pub(crate) fn u64_at(bytes: &[u8], at: usize) -> u64 {
    let Some(chunk) = bytes.get(at..at + 8) else {
        return 0;
    };
    u64::from_le_bytes(chunk.try_into().unwrap_or([0; 8]))
}
