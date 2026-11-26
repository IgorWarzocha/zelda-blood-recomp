//! SHA-256 for RomFS index, image, and overlay checks.

use sha2::{Digest, Sha256};

/// Stream a file through SHA-256. The digest is the whole file, in order.
pub fn hash_file(path: &std::path::Path) -> std::io::Result<String> {
    use std::io::Read;
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0; 64 * 1024];
    loop {
        let count = match file.read(&mut buffer) {
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        if count == 0 {
            break;
        }
        hasher.update(&buffer[..count]);
    }
    Ok(hex(&hasher.finalize().into()))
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

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::{hash_file, hex};
    use crate::disk;
    use crate::test_tmp::Scratch;

    const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    const MILLION_A: &str = "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0";

    #[test]
    fn streamed_file_matches_known_answer() {
        let scratch = Scratch::new();
        let path = scratch.path().join("abc");
        std::fs::write(&path, b"abc").unwrap();
        assert_eq!(hash_file(&path).unwrap(), ABC);

        let path = scratch.path().join("window");
        let mut file = std::fs::File::create(&path).unwrap();
        file.write_all(b"XabcY").unwrap();
        let file = std::fs::File::open(&path).unwrap();
        assert_eq!(hex(&disk::hash_file(&file, 1, 3).unwrap()), ABC);

        let path = scratch.path().join("million");
        std::fs::write(&path, vec![b'a'; 1_000_000]).unwrap();
        assert_eq!(hash_file(&path).unwrap(), MILLION_A);
    }
}
