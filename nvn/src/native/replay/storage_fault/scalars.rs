//! Selected-source GPU-written scalar evidence on the existing fault ticket.
#![allow(dead_code)]
use super::Error;
use shader::native as n;

pub(in crate::native::replay) fn capture_source_from_env() -> Result<Option<[u8; 32]>, Error> {
    let value = match std::env::var("ZELDA_NATIVE_FAULT_SOURCE") {
        Ok(value) => value,
        Err(std::env::VarError::NotPresent) => return Ok(None),
        Err(_) => {
            return Err(Error::Unsupported(
                "ZELDA_NATIVE_FAULT_SOURCE is not UTF-8".into(),
            ));
        }
    };
    if value.len() != 64 || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(Error::Unsupported(
            "ZELDA_NATIVE_FAULT_SOURCE requires one exact 64-digit native source identity".into(),
        ));
    }
    let mut identity = [0; 32];
    for (i, byte) in identity.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&value[i * 2..i * 2 + 2], 16).map_err(|_| Error::Argument)?;
    }
    eprintln!(
        "nvn: selected native first-fault scalar capture source={value}; same verdict record/ticket/wait, GPU-written operands retained only for actual faults"
    );
    Ok(Some(identity))
}

#[derive(Debug)]
pub(super) struct Scalars {
    instruction_words: [u32; 4],
    gpr_0_63: [u32; 64],
    ur_0_15: [u32; 16],
    p_0_6: [u32; 7],
    up_0_6: [u32; 7],
    local_id_xyz: [u32; 3],
    workgroup_id_xyz: [u32; 3],
}

pub(super) fn decode(bytes: &[u8]) -> Result<Scalars, String> {
    if bytes.len() != n::FAULT_CAPTURE_WORDS * 4 || bytes.len() != 105 * 4 {
        return Err(format!("incomplete scalar tail: {} bytes", bytes.len()));
    }
    let words: Vec<_> = bytes
        .chunks_exact(4)
        .map(|bytes| u32::from_le_bytes(bytes.try_into().unwrap()))
        .collect();
    if words[0] != n::FAULT_CAPTURE_MAGIC {
        return Err(format!(
            "scalar tail magic/version mismatch: expected={:#x} observed={:#x}",
            n::FAULT_CAPTURE_MAGIC,
            words[0]
        ));
    }
    Ok(Scalars {
        instruction_words: words[1..5].try_into().unwrap(),
        gpr_0_63: words[5..69].try_into().unwrap(),
        ur_0_15: words[69..85].try_into().unwrap(),
        p_0_6: words[85..92].try_into().unwrap(),
        up_0_6: words[92..99].try_into().unwrap(),
        local_id_xyz: words[99..102].try_into().unwrap(),
        workgroup_id_xyz: words[102..105].try_into().unwrap(),
    })
}
