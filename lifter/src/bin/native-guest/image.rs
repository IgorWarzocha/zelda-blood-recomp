//! Read the original NSO text, then apply exactly the declared permanent patches.
use serde::Deserialize;
use sha2::{Digest, Sha256};

#[derive(Deserialize)]
pub struct ImageWord {
    pub pc: u64,
    pub original: u32,
    pub replacement: u32,
}

pub fn load(
    bytes: &[u8],
    base: u64,
    text: [u64; 2],
    sha256: &str,
    patched_sha256: &str,
    patches: &[ImageWord],
) -> Result<Vec<u8>, String> {
    if format!("{:x}", Sha256::digest(bytes)) != sha256 {
        return Err("original NSO hash does not match execution manifest".into());
    }
    if bytes.len() < 0x100 || &bytes[..4] != b"NSO0" {
        return Err("malformed NSO header".into());
    }
    let word = |offset| u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap()) as usize;
    let (file_off, mem_off, size) = (word(0x10), word(0x14), word(0x18));
    if text[0] != base + mem_off as u64 || text[1] < text[0] + size as u64 {
        return Err("NSO text extent does not match manifest".into());
    }
    let compressed = word(0xc) & 1 != 0;
    let stored = if compressed { word(0x60) } else { size };
    let raw = bytes
        .get(file_off..file_off + stored)
        .ok_or("truncated NSO text")?;
    let mut image = vec![0; (text[1] - base) as usize];
    let segment = &mut image[mem_off..mem_off + size];
    if compressed {
        decompress(raw, segment).ok_or("invalid LZ4 NSO text")?;
    } else {
        segment.copy_from_slice(raw);
    }
    for patch in patches
        .iter()
        .filter(|patch| (text[0]..text[1]).contains(&patch.pc))
    {
        let offset = (patch.pc - base) as usize;
        let slot = image
            .get_mut(offset..offset + 4)
            .ok_or("unaligned image patch extent")?;
        if patch.pc & 3 != 0 || slot != patch.original.to_le_bytes() {
            return Err(format!("original text patch mismatch at {:#x}", patch.pc));
        }
        slot.copy_from_slice(&patch.replacement.to_le_bytes());
    }
    if format!("{:x}", Sha256::digest(&image[mem_off..])) != patched_sha256 {
        return Err("patched text hash does not match execution manifest".into());
    }
    Ok(image)
}

fn decompress(mut src: &[u8], out: &mut [u8]) -> Option<()> {
    let mut produced = 0usize;
    while let Some((token, tail)) = src.split_first() {
        src = tail;
        let literals = length(&mut src, usize::from(token >> 4))?;
        let literal_end = produced.checked_add(literals)?;
        out.get_mut(produced..literal_end)?
            .copy_from_slice(src.get(..literals)?);
        src = src.get(literals..)?;
        produced = literal_end;
        if src.is_empty() {
            break;
        }
        let offset = u16::from_le_bytes(src.get(..2)?.try_into().ok()?) as usize;
        src = src.get(2..)?;
        if offset == 0 || offset > produced {
            return None;
        }
        let count = length(&mut src, usize::from(token & 15))?.checked_add(4)?;
        let end = produced.checked_add(count)?;
        if end > out.len() {
            return None;
        }
        let origin = produced - offset;
        for _ in 0..count / offset {
            // Repeating the first window handles overlapping LZ4 matches.
            out.copy_within(origin..origin + offset, produced);
            produced += offset;
        }
        out.copy_within(origin..origin + count % offset, produced);
        produced = end;
    }
    (produced == out.len()).then_some(())
}

fn length(src: &mut &[u8], mut initial: usize) -> Option<usize> {
    if initial == 15 {
        loop {
            let (&ext, tail) = src.split_first()?;
            *src = tail;
            initial = initial.checked_add(usize::from(ext))?;
            if ext != 255 {
                break;
            }
        }
    }
    Some(initial)
}
