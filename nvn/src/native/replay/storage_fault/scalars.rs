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
    gpr_0_254: [u32; n::FAULT_CAPTURE_GPRS],
    ur_0_62: [u32; n::FAULT_CAPTURE_URS],
    p_0_6: [u32; 7],
    up_0_6: [u32; 7],
    invocation: Invocation,
}

#[derive(Debug)]
enum Invocation {
    Compute {
        local_id_xyz: [u32; 3],
        workgroup_id_xyz: [u32; 3],
    },
    Fragment {
        frag_coord_f32_bits: [u32; 4],
        front_facing: u32,
        helper_invocation: u32,
    },
}

pub(super) fn decode(bytes: &[u8]) -> Result<Scalars, String> {
    if bytes.len() != n::FAULT_CAPTURE_WORDS * 4 {
        return Err(format!("incomplete scalar tail: {} bytes", bytes.len()));
    }
    let words: Vec<_> = bytes
        .chunks_exact(4)
        .map(|bytes| u32::from_le_bytes(bytes.try_into().unwrap()))
        .collect();
    if !matches!(
        words[0],
        n::FAULT_CAPTURE_MAGIC | n::FAULT_CAPTURE_FRAGMENT_MAGIC
    ) {
        return Err(format!(
            "scalar tail magic/version mismatch: expected compute={:#x} or fragment={:#x} observed={:#x}",
            n::FAULT_CAPTURE_MAGIC,
            n::FAULT_CAPTURE_FRAGMENT_MAGIC,
            words[0]
        ));
    }
    let mut input = &words[1..];
    let result = Scalars {
        instruction_words: take(&mut input)?,
        gpr_0_254: take(&mut input)?,
        ur_0_62: take(&mut input)?,
        p_0_6: take(&mut input)?,
        up_0_6: take(&mut input)?,
        invocation: if words[0] == n::FAULT_CAPTURE_MAGIC {
            Invocation::Compute {
                local_id_xyz: take(&mut input)?,
                workgroup_id_xyz: take(&mut input)?,
            }
        } else {
            let frag_coord_f32_bits = take(&mut input)?;
            let [front_facing, helper_invocation] = take(&mut input)?;
            if front_facing > 1 || helper_invocation != 0 {
                return Err("invalid fragment first-fault invocation flags".into());
            }
            Invocation::Fragment {
                frag_coord_f32_bits,
                front_facing,
                helper_invocation,
            }
        },
    };
    if !input.is_empty() {
        return Err("scalar tail has trailing words".into());
    }
    Ok(result)
}

fn take<const N: usize>(input: &mut &[u32]) -> Result<[u32; N], String> {
    let (values, rest) = input.split_at_checked(N).ok_or("truncated scalar bank")?;
    *input = rest;
    Ok(values.try_into().unwrap())
}
