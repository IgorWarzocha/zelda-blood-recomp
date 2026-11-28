//! SHA-256 for RomFS index, image, and overlay checks.

/// Stream a file through SHA-256. The digest is the whole file, in order.
pub fn hash_file(path: &std::path::Path) -> std::io::Result<String> {
    let file = std::fs::File::open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "hash requires a regular file",
        ));
    }
    Ok(hex(&crate::disk::hash_file(&file, 0, metadata.len())?))
}

pub(crate) fn hex(digest: &[u8; 32]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0xf) as usize] as char);
    }
    out
}
