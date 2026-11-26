//! SHA-256. Cache identities use the same digest as `rt_sha256` in the C service.
//! Parts are absorbed in order and are not concatenated first.

use sha2::{Digest, Sha256};

pub fn sha256(data: &[u8]) -> [u8; 32] {
    Sha256::digest(data).into()
}

/// Hash the exact concatenation without allocating a second complete input.
/// Boundaries between parts have no effect on the SHA-256 byte stream.
pub fn sha256_parts<I, B>(parts: I) -> [u8; 32]
where
    I: IntoIterator<Item = B>,
    B: AsRef<[u8]>,
{
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update(part.as_ref());
    }
    hasher.finalize().into()
}

#[cfg(test)]
mod tests {
    use super::{sha256, sha256_parts};

    fn published(hex: &str) -> [u8; 32] {
        std::array::from_fn(|index| u8::from_str_radix(&hex[index * 2..index * 2 + 2], 16).unwrap())
    }

    #[test]
    fn known_answers() {
        let empty = published("e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        let abc = published("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        let long = published("248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1");
        let million = published("cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0");
        assert_eq!(sha256(b""), empty);
        assert_eq!(sha256(b"abc"), abc);
        assert_eq!(
            sha256(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            long
        );
        assert_eq!(sha256(&vec![b'a'; 1_000_000]), million);
    }

    #[test]
    fn streamed_parts_match_the_published_digest() {
        let abc = published("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        let long = published("248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1");
        let million = published("cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0");
        assert_eq!(sha256_parts(std::iter::empty::<&[u8]>()), sha256(b""));
        assert_eq!(sha256_parts([b"a".as_slice(), b"", b"bc"]), abc);
        let message = b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq";
        assert_eq!(
            sha256_parts([&message[..1], &message[1..55], &message[55..]]),
            long
        );
        let data = vec![b'a'; 1_000_000];
        assert_eq!(sha256_parts(data.chunks(64)), million);
        assert_eq!(sha256_parts(data.chunks(1000)), million);
    }
}
