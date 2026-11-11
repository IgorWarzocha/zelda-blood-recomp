use crate::error::Error;
use crate::instruction::Word;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Stage {
    Vertex,
    TessControl,
    TessEval,
    Geometry,
    Fragment,
    Compute,
    Task,
    Mesh,
}

pub(crate) struct Guest {
    pub stage: Stage,
    pub words: Vec<Word>,
    pub local_size: [u32; 3],
}

fn word_at(bytes: &[u8], offset: usize) -> Option<u32> {
    let bytes = bytes.get(offset..offset + 4)?;
    Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

pub(crate) fn decode(control: &[u8], code: &[u8]) -> Result<Guest, Error> {
    if word_at(control, 0) != Some(0x9876_1234) || word_at(control, 4) != Some(0xc9) {
        return Err(Error::Control);
    }
    let length = word_at(control, 0x38).ok_or(Error::Control)? as usize;
    if length > code.len() || length < 16 || !length.is_multiple_of(16) {
        return Err(Error::Code);
    }
    let header_word = word_at(code, 0).ok_or(Error::Code)?;
    let graphics = matches!(header_word & 31, 1 | 2) && (header_word >> 5) & 31 == 4;
    let (stage, header, local_size) = if graphics {
        if length <= 0x80 {
            return Err(Error::Code);
        }
        let kind = (header_word >> 10) & 15;
        let stage = match kind {
            1 => Stage::Vertex,
            2 => Stage::TessControl,
            3 => Stage::TessEval,
            4 => Stage::Geometry,
            5 => Stage::Fragment,
            _ => return Err(Error::Code),
        };
        (stage, 0x80, [1, 1, 1])
    } else {
        let stage = match control.get(0x56).copied() {
            Some(5) => Stage::Compute,
            Some(6) => Stage::Task,
            Some(7) => Stage::Mesh,
            _ => return Err(Error::Code),
        };
        (stage, 0, local_size(control))
    };
    if !length.is_multiple_of(16) || length <= header {
        return Err(Error::Code);
    }
    let mut words = Vec::with_capacity((length - header) / 16);
    let mut at = header;
    while at + 16 <= length {
        words.push(Word::parse(&code[at..at + 16]).ok_or(Error::Code)?);
        at += 16;
    }
    if words.is_empty() {
        return Err(Error::Code);
    }
    Ok(Guest {
        stage,
        words,
        local_size,
    })
}

fn local_size(control: &[u8]) -> [u32; 3] {
    let mut size = [1, 1, 1];
    for (index, lane) in size.iter_mut().enumerate() {
        if let Some(value) = word_at(control, 0x58 + index * 4)
            && (1..=1024).contains(&value)
        {
            *lane = value;
        }
    }
    size
}
