//! Test NSO bytes. Uncompressed segments store their decoded length in the file.

pub(super) struct Payload {
    pub mem: u32,
    pub decoded_len: u32,
    pub file_bytes: Vec<u8>,
    pub compressed: bool,
    pub csize: u32,
}

pub(super) fn write_nso(segs: [Payload; 3], bss: u32) -> Vec<u8> {
    let mut file = vec![0u8; 0x100];
    file[..4].copy_from_slice(b"NSO0");
    let mut flags = 0u32;
    let mut cursor = 0x100u32;
    for (index, seg) in segs.iter().enumerate() {
        let at = 0x10 + index * 0x10;
        put_u32(&mut file, at, cursor);
        put_u32(&mut file, at + 4, seg.mem);
        put_u32(&mut file, at + 8, seg.decoded_len);
        put_u32(&mut file, 0x60 + index * 4, seg.csize);
        if seg.compressed {
            flags |= 1 << index;
        }
        cursor = cursor.saturating_add(seg.file_bytes.len() as u32);
    }
    put_u32(&mut file, 0x0c, flags);
    put_u32(&mut file, 0x3c, bss);
    for seg in &segs {
        file.extend_from_slice(&seg.file_bytes);
    }
    file
}

pub(super) fn lz4_literals(data: &[u8]) -> Vec<u8> {
    if data.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut extra = data.len();
    let head = extra.min(15) as u8;
    out.push(head << 4);
    if extra >= 15 {
        extra -= 15;
        while extra >= 255 {
            out.push(255);
            extra -= 255;
        }
        out.push(extra as u8);
    }
    out.extend_from_slice(data);
    out
}

pub(super) fn raw(mem: u32, bytes: Vec<u8>, compress: bool, zero_csize: bool) -> Payload {
    let decoded_len = bytes.len() as u32;
    if compress {
        let file_bytes = lz4_literals(&bytes);
        let csize = file_bytes.len() as u32;
        return Payload {
            mem,
            decoded_len,
            file_bytes,
            compressed: true,
            csize,
        };
    }
    let csize = if zero_csize { 0 } else { decoded_len };
    Payload {
        mem,
        decoded_len,
        file_bytes: bytes,
        compressed: false,
        csize,
    }
}

pub(super) fn put_u16(buf: &mut [u8], off: usize, value: u16) {
    buf[off..off + 2].copy_from_slice(&value.to_le_bytes());
}

pub(super) fn put_u32(buf: &mut [u8], off: usize, value: u32) {
    buf[off..off + 4].copy_from_slice(&value.to_le_bytes());
}

pub(super) fn put_u64(buf: &mut [u8], off: usize, value: u64) {
    buf[off..off + 8].copy_from_slice(&value.to_le_bytes());
}

pub(super) fn put_i32(buf: &mut [u8], off: usize, value: i32) {
    buf[off..off + 4].copy_from_slice(&value.to_le_bytes());
}

pub(super) fn put_i64(buf: &mut [u8], off: usize, value: i64) {
    buf[off..off + 8].copy_from_slice(&value.to_le_bytes());
}
