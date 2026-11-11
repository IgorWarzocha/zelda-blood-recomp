use crate::error::Error;
use crate::instruction::Word;

fn word_at(bytes: &[u8], offset: usize) -> Option<u32> {
    let bytes = bytes.get(offset..offset + 4)?;
    Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

/// Captured vertex instructions, including the unconditional EXIT that ends them.
pub(crate) fn vertex(control: &[u8], code: &[u8]) -> Result<Vec<Word>, Error> {
    if word_at(control, 0) != Some(0x9876_1234) || word_at(control, 4) != Some(0xc9) {
        return Err(Error::Control);
    }
    let length = word_at(control, 0x38).ok_or(Error::Control)? as usize;
    if length > code.len() || length <= 0x80 || !(length - 0x80).is_multiple_of(16) {
        return Err(Error::Code);
    }
    let header = word_at(code, 0).ok_or(Error::Code)?;
    let graphics = matches!(header & 31, 1 | 2) && (header >> 5) & 31 == 4;
    if !graphics {
        return Err(Error::Code);
    }
    if (header >> 10) & 15 != 1 {
        return Err(Error::NotVertex);
    }
    let mut words = Vec::new();
    let mut at = 0x80;
    while at + 16 <= length {
        let word = Word::parse(&code[at..at + 16]).ok_or(Error::Code)?;
        let exit = word.opcode() == 0x94d
            && word.predicate() == 7
            && word.bits(87, 4) == 7
            && word.bits(84, 2) == 0;
        words.push(word);
        at += 16;
        if exit {
            return Ok(words);
        }
    }
    Err(Error::Code)
}
