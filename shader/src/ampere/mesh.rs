//! Paired NVN2 task/mesh metadata from runtime/nvn_mesh_control.h and
//! nvn2_lower.cpp. Stage pairing changes shader identity, not instructions.
use super::{Error, Program, lower_with, put, word};

pub fn native_kind(control: &[u8]) -> Option<u32> {
    (super::is_native(control) && control.len() > 0x56 && word(control, 8) == 0x14)
        .then(|| u32::from(control[0x56]))
        .filter(|&kind| matches!(kind, 6 | 7))
}

pub fn identity(control: &[u8], code: &[u8]) -> Result<u64, Error> {
    if control.len() < 0x48 {
        return Err(Error::Control);
    }
    let size = match word(control, 0x30) {
        0 => 0xd8,
        size => size as usize,
    };
    let length = (word(control, 0x38) as usize).max(word(control, 0x44) as usize);
    if size > control.len() || length > code.len() {
        return Err(Error::Code);
    }
    Ok(control[..size]
        .iter()
        .chain(&code[..length])
        .fold(0xcbf29ce484222325u64, |hash, &byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
        }))
}

pub fn lower_mesh(
    control: &[u8],
    code: &[u8],
    task: Option<(&[u8], u64)>,
) -> Result<Program, Error> {
    let kind = native_kind(control).ok_or(Error::Control)?;
    if control.len() < 0x6a || code.len() < 0x90 || word(control, 0x38) < 0x90 {
        return Err(Error::Code);
    }
    let header = word(code, 0);
    if !matches!(header & 31, 1 | 2) || (header >> 5) & 31 != 4 {
        return Err(Error::Code);
    }
    let task = if kind == 6 {
        Some((control, identity(control, code)?))
    } else {
        task
    };
    if task.is_some_and(|(control, identity)| {
        native_kind(control) != Some(6) || identity == 0 || control.len() < 0x5e
    }) {
        return Err(Error::Control);
    }
    let mut metadata = [0; 216];
    metadata[..8].copy_from_slice(b"TKMSHCTX");
    put(&mut metadata, 8, 2);
    put(&mut metadata, 12, kind);
    let threads = (short(control, 0x58) & 63).max(1);
    put(&mut metadata, 16, threads);
    put(&mut metadata, 20, 32);
    put(&mut metadata, 44, 32);
    if let Some((task, identity)) = task {
        let passed = short(task, 0x5a).div_ceil(128).max(1);
        let local = passed + short(task, 0x5c).div_ceil(128);
        if local > 511 {
            return Err(Error::Control);
        }
        put(&mut metadata, 20, local * 32);
        put(&mut metadata, 44, local * 32);
        put(&mut metadata, 40, passed * 32);
        put(&mut metadata, 36, (short(task, 0x58) & 63).max(1));
        metadata[208..216].copy_from_slice(&identity.to_le_bytes());
    }
    if kind == 7 {
        put(
            &mut metadata,
            24,
            match control[0x5f] {
                1 => 0,
                2 => 1,
                _ => 4,
            },
        );
        let vertices = short(control, 0x60);
        let primitives = short(control, 0x62);
        if vertices == 0 || vertices > 511 || primitives == 0 || primitives > 1023 {
            return Err(Error::Control);
        }
        put(&mut metadata, 28, vertices);
        put(&mut metadata, 32, primitives);
        metadata[48..128].copy_from_slice(&code[..80]);
        if short(control, 0x68) != 0 {
            let offset = word(control, 0x64) as usize;
            let length = word(control, 0x38) as usize;
            let c1_end = word(control, 0x44) as usize;
            let end = if c1_end > length && c1_end - length <= 0x10000 {
                c1_end
            } else {
                length
            };
            if offset % 256 != 0
                || offset
                    .checked_add(128)
                    .is_none_or(|end_at| end_at > end || end_at > code.len())
            {
                return Err(Error::Code);
            }
            let header = word(code, offset);
            if header & 31 != 1
                || (header >> 5) & 31 != 4
                || (header >> 10) & 15 != 4
                || header & (1 << 24) == 0
            {
                return Err(Error::Control);
            }
            metadata[128..208].copy_from_slice(&code[offset..offset + 80]);
        }
    }
    lower_with(control, code, Some(&metadata))
}

pub fn pair_mesh(control: &[u8], task: Option<&[u8]>) -> Result<Vec<u8>, Error> {
    let start = 0x780;
    let mesh = control.get(start..start + 216).ok_or(Error::Control)?;
    if &mesh[..8] != b"TKMSHCTX" || word(mesh, 8) != 2 || word(mesh, 12) != 7 {
        return Err(Error::Control);
    }
    let mut out = control.to_vec();
    let metadata = &mut out[start..start + 216];
    if let Some(task) = task {
        let task = task.get(start..start + 216).ok_or(Error::Control)?;
        if &task[..8] != b"TKMSHCTX" || word(task, 8) != 2 || word(task, 12) != 6 {
            return Err(Error::Control);
        }
        for (to, from) in [(36, 16), (20, 20), (44, 20), (40, 40)] {
            put(metadata, to, word(task, from));
        }
        metadata[208..216].copy_from_slice(&task[208..216]);
    } else {
        put(metadata, 36, 0);
        put(metadata, 20, 32);
        put(metadata, 44, 32);
        put(metadata, 40, 0);
        metadata[208..216].fill(0);
    }
    Ok(out)
}

fn short(bytes: &[u8], offset: usize) -> u32 {
    u32::from(u16::from_le_bytes(
        bytes[offset..offset + 2].try_into().unwrap(),
    ))
}
