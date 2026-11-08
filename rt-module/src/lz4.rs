//! LZ4 block decode for one NSO segment.
//!
//! The stream ends after a final literal run. Match copies are byte by byte when
//! the match overlaps the bytes just written.

pub(crate) fn decompress(src: &[u8], dst: &mut [u8]) -> bool {
    let mut src_at = 0usize;
    let mut dst_at = 0usize;
    while src_at < src.len() {
        let token = src[src_at];
        src_at += 1;
        let Some(literal) = ext_len(src, &mut src_at, (token >> 4) as usize) else {
            return false;
        };
        if !copy_literal(src, &mut src_at, dst, &mut dst_at, literal) {
            return false;
        }
        if src_at >= src.len() {
            break;
        }
        let Some(offset) = read_offset(src, &mut src_at) else {
            return false;
        };
        let Some(mut match_len) = ext_len(src, &mut src_at, (token & 0x0f) as usize) else {
            return false;
        };
        match_len += 4;
        if !copy_match(dst, &mut dst_at, offset, match_len) {
            return false;
        }
    }
    dst_at == dst.len()
}

fn ext_len(src: &[u8], src_at: &mut usize, base: usize) -> Option<usize> {
    let mut len = base;
    if base == 15 {
        loop {
            let extra = *src.get(*src_at)?;
            *src_at += 1;
            len = len.checked_add(extra as usize)?;
            if extra != 255 {
                break;
            }
        }
    }
    Some(len)
}

fn copy_literal(
    src: &[u8],
    src_at: &mut usize,
    dst: &mut [u8],
    dst_at: &mut usize,
    len: usize,
) -> bool {
    let Some(src_end) = src_at.checked_add(len) else {
        return false;
    };
    let Some(dst_end) = dst_at.checked_add(len) else {
        return false;
    };
    let Some(from) = src.get(*src_at..src_end) else {
        return false;
    };
    let Some(into) = dst.get_mut(*dst_at..dst_end) else {
        return false;
    };
    into.copy_from_slice(from);
    *src_at = src_end;
    *dst_at = dst_end;
    true
}

fn read_offset(src: &[u8], src_at: &mut usize) -> Option<usize> {
    let bytes = src.get(*src_at..src_at.checked_add(2)?)?;
    *src_at += 2;
    Some(usize::from(bytes[0]) | (usize::from(bytes[1]) << 8))
}

fn copy_match(dst: &mut [u8], dst_at: &mut usize, offset: usize, len: usize) -> bool {
    if offset == 0
        || offset > *dst_at
        || dst_at
            .checked_add(len)
            .map(|end| end > dst.len())
            .unwrap_or(true)
    {
        return false;
    }
    if offset >= len {
        let start = *dst_at;
        let from = start - offset;
        dst.copy_within(from..from + len, start);
        *dst_at += len;
        return true;
    }
    for _ in 0..len {
        dst[*dst_at] = dst[*dst_at - offset];
        *dst_at += 1;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::decompress;

    #[test]
    fn literals_and_an_overlapping_match_round_trip() {
        let mut out = [0; 5];
        assert!(decompress(&[0x10, b'a', 1, 0], &mut out));
        assert_eq!(&out, b"aaaaa");
    }

    #[test]
    fn a_long_literal_run_uses_the_extra_length_bytes() {
        let mut src = vec![0xf0, 5];
        src.extend(std::iter::repeat(b'z').take(20));
        let mut out = [0; 20];
        assert!(decompress(&src, &mut out));
        assert_eq!(out, [b'z'; 20]);
    }

    #[test]
    fn a_zero_match_offset_is_corrupt() {
        let mut out = [0; 4];
        assert!(!decompress(&[0x00, 0, 0], &mut out));
    }
}
