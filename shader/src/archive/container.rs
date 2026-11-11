use std::borrow::Cow;
use std::collections::HashMap;

use super::Error;

const MAX_DECODED: usize = 1024 * 1024 * 1024;

pub(super) fn span(data: &[u8], at: usize, len: usize) -> Result<&[u8], Error> {
    let end = at
        .checked_add(len)
        .ok_or_else(|| Error("archive range overflow".into()))?;
    data.get(at..end).ok_or_else(|| {
        Error(format!(
            "archive range {at:#x}..{end:#x} exceeds {:#x}",
            data.len()
        ))
    })
}

pub(super) fn u32(data: &[u8], at: usize) -> Result<u32, Error> {
    Ok(u32::from_le_bytes(span(data, at, 4)?.try_into().unwrap()))
}

pub(super) fn pointer(data: &[u8], at: usize) -> Result<usize, Error> {
    usize::try_from(u64::from_le_bytes(span(data, at, 8)?.try_into().unwrap()))
        .map_err(|_| Error("archive pointer exceeds host address width".into()))
}

pub(super) fn decode<'a>(
    bytes: &'a [u8],
    dictionaries: &HashMap<u32, Vec<u8>>,
) -> Result<Cow<'a, [u8]>, Error> {
    if bytes.get(..4) != Some(&[0x28, 0xb5, 0x2f, 0xfd]) {
        return Ok(Cow::Borrowed(bytes));
    }
    let length = zstd::zstd_safe::get_frame_content_size(bytes)
        .map_err(|err| Error(format!("zstd frame header: {err:?}")))?
        .map(|n| usize::try_from(n).unwrap_or(usize::MAX))
        .unwrap_or(MAX_DECODED);
    if length > MAX_DECODED {
        return Err(Error(format!(
            "zstd archive expands beyond {MAX_DECODED} bytes"
        )));
    }
    let id = zstd::zstd_safe::get_dict_id_from_frame(bytes)
        .map(|id| id.get())
        .unwrap_or(0);
    let dictionary = if id == 0 {
        &[][..]
    } else {
        dictionaries
            .get(&id)
            .map(Vec::as_slice)
            .ok_or_else(|| Error(format!("missing real game zstd dictionary {id}")))?
    };
    let mut decoder = zstd::bulk::Decompressor::with_dictionary(dictionary)
        .map_err(|err| Error(format!("zstd dictionary {id}: {err}")))?;
    decoder
        .decompress(bytes, length)
        .map(Cow::Owned)
        .map_err(|err| Error(format!("zstd archive decode: {err}")))
}

pub(super) fn sarc(data: &[u8]) -> Result<Vec<(String, &[u8])>, Error> {
    if span(data, 0, 4)? != b"SARC" {
        return Err(Error("dictionary/archive is not SARC".into()));
    }
    let little = match span(data, 6, 2)? {
        [0xff, 0xfe] => true,
        [0xfe, 0xff] => false,
        _ => return Err(Error("SARC byte order marker".into())),
    };
    let word = |at| -> Result<u32, Error> {
        let bytes = span(data, at, 4)?.try_into().unwrap();
        Ok(if little {
            u32::from_le_bytes(bytes)
        } else {
            u32::from_be_bytes(bytes)
        })
    };
    let half = |at| -> Result<u16, Error> {
        let bytes = span(data, at, 2)?.try_into().unwrap();
        Ok(if little {
            u16::from_le_bytes(bytes)
        } else {
            u16::from_be_bytes(bytes)
        })
    };
    let header = half(4)? as usize;
    let length = word(8)? as usize;
    let payload = word(12)? as usize;
    if length != data.len() || header < 0x14 || payload > length {
        return Err(Error("SARC declared size/header/data offset".into()));
    }
    if span(data, header, 4)? != b"SFAT" {
        return Err(Error("SARC SFAT missing".into()));
    }
    let count = half(header + 6)? as usize;
    let nodes = header + half(header + 4)? as usize;
    let sfnt = nodes + count * 16;
    if span(data, sfnt, 4)? != b"SFNT" {
        return Err(Error("SARC SFNT missing".into()));
    }
    let names = sfnt + half(sfnt + 4)? as usize;
    if names > payload {
        return Err(Error("SARC names overlap file data".into()));
    }
    let mut members = Vec::with_capacity(count);
    let mut ranges = Vec::with_capacity(count);
    for index in 0..count {
        let at = nodes + index * 16;
        let attr = word(at + 4)?;
        let start = word(at + 8)? as usize;
        let end = word(at + 12)? as usize;
        if start > end || end > length - payload {
            return Err(Error(format!("SARC member {index} data range")));
        }
        let name = if attr >> 24 == 0 {
            format!("#{index}")
        } else {
            let at = names + ((attr & 0x00ff_ffff) as usize) * 4;
            let tail = data
                .get(at..payload)
                .ok_or_else(|| Error("SARC member name offset".into()))?;
            let end = tail
                .iter()
                .position(|&b| b == 0)
                .ok_or_else(|| Error("SARC member name is not terminated".into()))?;
            String::from_utf8_lossy(&tail[..end]).into_owned()
        };
        ranges.push((start, end));
        members.push((name, span(data, payload + start, end - start)?));
    }
    ranges.sort_unstable();
    for pair in ranges.windows(2) {
        if pair[1].0 < pair[0].1 && pair[0] != pair[1] {
            return Err(Error("SARC members partially overlap".into()));
        }
    }
    Ok(members)
}
