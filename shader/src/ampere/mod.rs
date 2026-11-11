//! NVN 2 Ampere -> portable NVN/Maxwell adapter. Eglantine performs instruction
//! lowering; this module preserves the working runtime's scheduling and c1 ABI.
//! Cargo builds the native adapter against patched disposable copies of the
//! bundled `vendor/eglantine` headers; both inputs fingerprint its cache namespace.

mod cache;
mod disk;
#[cfg(ampere_native)]
mod ffi;
mod mesh;
pub(crate) mod provenance;
pub use cache::Cache;
pub use mesh::{identity, lower_mesh, native_kind, pair_mesh};

use crate::CONTROL_BYTES;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Error {
    Unavailable,
    Control,
    Code,
    PairedMeshRequired,
    Instruction { offset: usize },
    Extension { instruction: usize },
    Persistence(String),
}

#[derive(Clone)]
pub struct Program {
    pub control: Vec<u8>,
    pub code: Vec<u8>,
}

pub fn available() -> bool {
    cfg!(ampere_native)
}

pub fn is_native(control: &[u8]) -> bool {
    control.len() >= 8 && word(control, 0) == 0x9876_1234 && word(control, 4) == 0xc9
}

/// Exact normalized raw source identity used by static discovery and live loads.
pub fn source_digest(
    control: &[u8],
    code: &[u8],
    task: Option<(&[u8], u64)>,
) -> Result<[u8; 32], Error> {
    let (control, code) = source_parts(control, code)?;
    let task = if native_kind(control).is_some() {
        task
    } else {
        None
    };
    Ok(disk::key(control, code, task))
}

/// Declared original extents, independent of archive padding or live allocation
/// capacity. Persistence and its identity check must use this same boundary.
pub(crate) fn source_parts<'a>(
    control: &'a [u8],
    code: &'a [u8],
) -> Result<(&'a [u8], &'a [u8]), Error> {
    if !is_native(control) || control.len() < 0x48 {
        return Err(Error::Control);
    }
    let control_len = match word(control, 0x30) {
        0 => 0xd8,
        n => n as usize,
    };
    let code_len = (word(control, 0x38) as usize).max(word(control, 0x44) as usize);
    if control_len < 0xb7 || control_len > control.len() || code_len < 16 || code_len > code.len() {
        return Err(Error::Code);
    }
    Ok((&control[..control_len], &code[..code_len]))
}

pub(crate) fn source_directory(root: &std::path::Path) -> std::path::PathBuf {
    disk::directory(root)
}

pub(crate) fn prepared_source(root: &std::path::Path, source: &[u8; 32]) -> Option<Program> {
    disk::read(&disk::directory(root), source)
}

pub fn lower(control: &[u8], code: &[u8]) -> Result<Program, Error> {
    lower_with(control, code, None)
}

fn lower_with(control: &[u8], code: &[u8], mesh: Option<&[u8; 216]>) -> Result<Program, Error> {
    if !is_native(control) || control.len() < 0xb7 {
        return Err(Error::Control);
    }
    let length = word(control, 0x38) as usize;
    let control_length = match word(control, 0x30) {
        0 => 0xd8,
        n => n as usize,
    };
    let c1_at = word(control, 0x40) as usize;
    let c1_end = word(control, 0x44) as usize;
    if control_length > control.len() || control_length < 0xb7 {
        return Err(Error::Control);
    }
    if length > code.len()
        || length < 16
        || length % 16 != 0
        || c1_end > code.len()
        || c1_end < c1_at
        || c1_end - c1_at > 0x10000
        || (c1_end - c1_at) % 4 != 0
    {
        return Err(Error::Code);
    }
    let w0 = word(code, 0);
    let graphics = matches!(w0 & 31, 1 | 2) && (w0 >> 5) & 31 == 4;
    let kind = if graphics { (w0 >> 10) & 15 } else { 0 };
    if native_kind(control).is_some() && mesh.is_none() {
        return Err(Error::PairedMeshRequired);
    }
    let header = if graphics { 0x80 } else { 0 };
    if length <= header {
        return Err(Error::Code);
    }
    let (instructions, offsets) =
        lower_instructions(&code[header..length], if mesh.is_some() { 0 } else { kind })?;
    for (index, &instruction) in instructions.iter().enumerate() {
        if (mesh.is_none() && instruction >> 49 == 0xefc0_0000_0000_0000u64 >> 49)
            || (instruction >> 48 == 0x5080 && (instruction >> 20) & 15 == 9)
            || (instruction >> 48 == 0xeb38 && instruction & (1 << 23) != 0)
        {
            return Err(Error::Extension { instruction: index });
        }
    }
    let mut output = if graphics {
        let mut output = vec![0; 0x80];
        output[0x30..0x80].copy_from_slice(&code[..0x50]);
        if mesh.is_none() && kind == 4 {
            put(&mut output, 0x30, (w0 & !0x3ff) | 1 | (3 << 5));
        }
        output
    } else {
        Vec::new()
    };
    output.extend_from_slice(&0u64.to_le_bytes());
    output.extend_from_slice(&0x50b0_0000_0007_0f00u64.to_le_bytes());
    let mut position = 0x10;
    const EXIT: u64 = 0xe300_0000_0070_000f;
    for mut instruction in instructions.into_iter().chain([EXIT; 4]) {
        if position % 32 == 0 {
            output.extend_from_slice(&0u64.to_le_bytes());
            position += 8;
        }
        if instruction >> 52 == 0xe24
            && (instruction >> 20) & 0xff_ffff == 0xff_fff8
            && (instruction >> 16) & 15 == 7
        {
            instruction = EXIT;
        }
        output.extend_from_slice(&instruction.to_le_bytes());
        position += 8;
    }
    let c1_offset = u32::try_from(output.len()).map_err(|_| Error::Code)?;
    let brx = code[header..length]
        .chunks_exact(16)
        .take(offsets.len())
        .any(|insn| matches!(word(insn, 0) & 0xfff, 0x949 | 0x958));
    for constant in code[c1_at..c1_end].chunks_exact(4) {
        let mut value = word(constant, 0);
        if brx && value % 16 == 0 {
            if let Some(&index) = offsets.get(value as usize / 16) {
                value = 0x50 + index * 8 + ((index + 1) / 3) * 8;
            }
        }
        output.extend_from_slice(&value.to_le_bytes());
    }
    while output.len() % 8 != 0 {
        output.push(0);
    }
    let mut portable = vec![0; CONTROL_BYTES];
    put(&mut portable, 0x700, c1_offset);
    put(
        &mut portable,
        0x704,
        u32::try_from(output.len()).map_err(|_| Error::Code)?,
    );
    let stage = if let Some(metadata) = mesh {
        word(metadata, 12)
    } else if !graphics {
        5
    } else {
        match kind {
            5 => 1,
            4 => 2,
            2 => 3,
            3 => 4,
            _ => 0,
        }
    };
    put(&mut portable, 0x714, stage);
    portable[0x858..0x860].copy_from_slice(b"DKRBANK1");
    if let Some(mesh) = mesh {
        portable[0x780..0x858].copy_from_slice(mesh);
    }
    if !graphics {
        portable[0x748..0x754].copy_from_slice(&control[0x58..0x64]);
        portable[0x860..0x864].copy_from_slice(b"DKC1");
        portable[0x864..0x868].copy_from_slice(&[
            control[0xb6],
            control[0xb1],
            control[0xb2],
            control[0xb3],
        ]);
        portable[0x868..0x86c].copy_from_slice(&control[0x64..0x68]);
        portable[0x86c..0x874].copy_from_slice(&control[0xa9..0xb1]);
    }
    Ok(Program {
        control: portable,
        code: output,
    })
}

#[cfg(ampere_native)]
fn lower_instructions(code: &[u8], kind: u32) -> Result<(Vec<u64>, Vec<u32>), Error> {
    ffi::lower(code, kind)
}
#[cfg(not(ampere_native))]
fn lower_instructions(_: &[u8], _: u32) -> Result<(Vec<u64>, Vec<u32>), Error> {
    Err(Error::Unavailable)
}

fn word(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}
fn put(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}
