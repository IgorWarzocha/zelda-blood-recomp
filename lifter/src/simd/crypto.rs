//! AES and SHA helpers.

use crate::Unsupported;
use crate::bits::bits;

pub(crate) fn aes(word: u32) -> Result<String, Unsupported> {
    if bits(word, 22, 2) != 0 {
        return Err(Unsupported::new("aes size"));
    }
    let opc = bits(word, 12, 5);
    if !matches!(opc, 4 | 5 | 6 | 7) {
        return Err(Unsupported::new("aes opcode"));
    }
    Ok(format!(
        "sv_aes(c, {}, {}, {});",
        opc - 4,
        bits(word, 0, 5),
        bits(word, 5, 5)
    ))
}

pub(crate) fn sha3(word: u32) -> Result<String, Unsupported> {
    if bits(word, 22, 2) != 0 {
        return Err(Unsupported::new("sha size"));
    }
    let opc = bits(word, 12, 3);
    let d = bits(word, 0, 5);
    let n = bits(word, 5, 5);
    let m = bits(word, 16, 5);
    let code = match opc {
        0 | 1 | 2 => format!("sv_sha1hash(c, {opc}, {d}, {n}, {m});"),
        3 => format!("sv_sha_misc(c, 0, {d}, {n}, {m});"),
        4 | 5 => format!("sv_sha256hash(c, {}, {d}, {n}, {m});", u32::from(opc == 4)),
        6 => format!("sv_sha_misc(c, 3, {d}, {n}, {m});"),
        _ => return Err(Unsupported::new("sha3 opcode")),
    };
    Ok(code)
}

pub(crate) fn sha2(word: u32) -> Result<String, Unsupported> {
    if bits(word, 22, 2) != 0 {
        return Err(Unsupported::new("sha size"));
    }
    let opc = bits(word, 12, 5);
    let d = bits(word, 0, 5);
    let n = bits(word, 5, 5);
    let op = match opc {
        0 => 4,
        1 => 1,
        2 => 2,
        _ => return Err(Unsupported::new("sha2 opcode")),
    };
    Ok(format!("sv_sha_misc(c, {op}, {d}, {n}, 0);"))
}
