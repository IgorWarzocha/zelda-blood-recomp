use super::super::{
    Error,
    container::{pointer, span, u32},
};

pub(super) fn half(data: &[u8], at: usize) -> Result<u16, Error> {
    Ok(u16::from_le_bytes(span(data, at, 2)?.try_into().unwrap()))
}

pub(super) fn string(data: &[u8], at: usize) -> Result<String, Error> {
    if at == 0 {
        return Err(Error("null resource string".into()));
    }
    let length = half(data, at)? as usize;
    let bytes = span(data, at + 2, length + 1)?;
    if bytes[length] != 0 {
        return Err(Error("resource string terminator".into()));
    }
    std::str::from_utf8(&bytes[..length])
        .map(str::to_owned)
        .map_err(|_| Error("resource string encoding".into()))
}

pub(super) fn name(data: &[u8], at: usize) -> Result<String, Error> {
    string(data, pointer(data, at)?)
}

pub(super) fn dictionary(data: &[u8], at: usize) -> Result<Vec<String>, Error> {
    if at == 0 {
        return Ok(Vec::new());
    }
    // BFRES 10 / FSHA 9 ResDict starts with a reserved zero word, not
    // the older _DIC signature. Its count and sentinel node follow it.
    if u32(data, at)? != 0 {
        return Err(Error("resource dictionary reserved word".into()));
    }
    let count = u32(data, at + 4)? as usize;
    let bytes = count
        .checked_add(1)
        .and_then(|n| n.checked_mul(16))
        .ok_or_else(|| Error("resource dictionary count overflow".into()))?;
    span(data, at + 8, bytes)?;
    let mut result = Vec::with_capacity(count);
    for i in 0..count {
        result.push(name(data, at + 8 + (i + 1) * 16 + 8)?);
    }
    let unique: std::collections::HashSet<_> = result.iter().collect();
    if unique.len() != result.len() {
        return Err(Error("duplicate resource dictionary key".into()));
    }
    Ok(result)
}

pub(super) fn header(data: &[u8], magic: &[u8; 4], major: u16) -> Result<(), Error> {
    if span(data, 0, 4)? != magic
        || span(data, 12, 2)? != [0xff, 0xfe]
        || half(data, 10)? != major
        || u32(data, 0x1c)? as usize != data.len()
    {
        return Err(Error(format!(
            "unsupported/malformed {:?} resource header",
            magic
        )));
    }
    Ok(())
}
