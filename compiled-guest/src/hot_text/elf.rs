//! The admission describes one x86-64 ELF, not a general memory-range request.

use std::{fs::File, os::unix::fs::FileExt};

use super::{Error, HUGE, Plan};

pub(super) fn validate(file: &File, plan: &Plan) -> Result<(), Error> {
    let wrong = || Error::decline("ELF headers or GNU build ID differ from hot-RX sidecar");
    let mut hdr = [0; 64];
    file.read_exact_at(&mut hdr, 0)?;
    let count = u16::from_le_bytes([hdr[56], hdr[57]]);
    if &hdr[..7] != b"\x7fELF\x02\x01\x01"
        || &hdr[16..20] != b"\x03\x00\x3e\x00"
        || &hdr[54..56] != b"\x38\x00"
        || !(1..=128).contains(&count)
    {
        return Err(wrong());
    }
    let mut table = vec![0u8; usize::from(count) * 56];
    file.read_exact_at(&mut table, word(&hdr, 32))?;
    let mut rx = 0;
    let mut builds = 0;
    for ph in table.chunks_exact(56) {
        let kind = dword(ph, 0);
        let flags = dword(ph, 4);
        let offset = word(ph, 8);
        let filesz = word(ph, 32);
        if kind == 1 && flags & 1 != 0 {
            if flags != 5
                || offset != plan.offset
                || word(ph, 16) != plan.vaddr as u64
                || filesz != plan.filesz
                || filesz != word(ph, 40)
                || word(ph, 48) < HUGE as u64
            {
                return Err(wrong());
            }
            rx += 1;
        } else if kind == 4 {
            if filesz > 64 * 1024 {
                return Err(wrong());
            }
            let mut buffer = vec![0u8; filesz as usize];
            file.read_exact_at(&mut buffer, offset)?;
            let mut notes = buffer.as_slice();
            while notes.len() >= 12 {
                let namesz = dword(&notes, 0) as usize;
                let descsz = dword(&notes, 4) as usize;
                let kind = dword(&notes, 8);
                let desc = 12 + namesz.next_multiple_of(4);
                let end = desc + descsz.next_multiple_of(4);
                if end > notes.len() {
                    return Err(wrong());
                }
                if kind == 3 && namesz == 4 && &notes[12..16] == b"GNU\0" {
                    if descsz != 20 {
                        return Err(wrong());
                    }
                    let id: String = notes[desc..desc + descsz]
                        .iter()
                        .map(|b| format!("{b:02x}"))
                        .collect();
                    if id != plan.build_id {
                        return Err(wrong());
                    }
                    builds += 1;
                }
                notes = &notes[end..];
            }
        }
    }
    if rx != 1 || builds != 1 {
        return Err(wrong());
    }
    Ok(())
}

fn word(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap())
}

fn dword(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}
