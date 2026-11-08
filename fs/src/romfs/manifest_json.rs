//! `index.json` object scan for a prepared RomFS directory.

use std::fs;
use std::path::Path;

use super::error::LoadError;

const INDEX_LIMIT: u64 = 64 << 20;

pub(super) struct Listed {
    pub(super) image_size: u64,
    pub(super) files: Vec<(String, u64, u64)>,
}

pub(super) fn read_manifest(path: &Path) -> Result<Listed, LoadError> {
    let meta = fs::metadata(path).map_err(|_| LoadError::PreparedMissing)?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > INDEX_LIMIT {
        return Err(LoadError::PreparedMissing);
    }
    let raw = fs::read(path).map_err(|_| LoadError::PreparedMissing)?;
    let mut scan = Scan { raw: &raw, i: 0 };
    scan.listed()
}

struct Scan<'a> {
    raw: &'a [u8],
    i: usize,
}

impl<'a> Scan<'a> {
    fn listed(&mut self) -> Result<Listed, LoadError> {
        self.eat(b'{')?;
        let mut status = None;
        let mut image_size = None;
        let mut files = None;
        let mut first = true;
        loop {
            self.ws();
            if self.peek() == Some(b'}') {
                self.i += 1;
                break;
            }
            if !first {
                self.eat(b',')?;
            }
            first = false;
            let key = self.string()?;
            self.eat(b':')?;
            match key.as_str() {
                "status" => status = Some(self.string()?),
                "romfs_size" => image_size = Some(self.u64()?),
                "files" => files = Some(self.files()?),
                _ => self.skip()?,
            }
        }
        self.ws();
        if self.i != self.raw.len() || status.as_deref() != Some("pass") {
            return Err(LoadError::PreparedManifest);
        }
        let Some(image_size) = image_size else {
            return Err(LoadError::PreparedManifest);
        };
        let Some(files) = files else {
            return Err(LoadError::PreparedManifest);
        };
        Ok(Listed { image_size, files })
    }

    fn files(&mut self) -> Result<Vec<(String, u64, u64)>, LoadError> {
        self.eat(b'[')?;
        let mut files = Vec::new();
        let mut first = true;
        loop {
            self.ws();
            if self.peek() == Some(b']') {
                self.i += 1;
                break;
            }
            if !first {
                self.eat(b',')?;
            }
            first = false;
            files.push(self.file()?);
        }
        Ok(files)
    }

    fn file(&mut self) -> Result<(String, u64, u64), LoadError> {
        self.eat(b'{')?;
        let mut path = None;
        let mut offset = None;
        let mut size = None;
        let mut first = true;
        loop {
            self.ws();
            if self.peek() == Some(b'}') {
                self.i += 1;
                break;
            }
            if !first {
                self.eat(b',')?;
            }
            first = false;
            let key = self.string()?;
            self.eat(b':')?;
            match key.as_str() {
                "path" => path = Some(self.string()?),
                "offset" => offset = Some(self.u64()?),
                "size" => size = Some(self.u64()?),
                _ => self.skip()?,
            }
        }
        match (path, offset, size) {
            (Some(path), Some(offset), Some(size)) => Ok((path, offset, size)),
            _ => Err(LoadError::PreparedManifest),
        }
    }

    fn string(&mut self) -> Result<String, LoadError> {
        self.ws();
        self.eat(b'"')?;
        let mut out = String::new();
        loop {
            let byte = self.bump()?;
            match byte {
                b'"' => return Ok(out),
                b'\\' => out.push(self.escape()?),
                raw if raw < 0x20 => return Err(LoadError::PreparedManifest),
                raw => {
                    let width = utf8_width(raw).ok_or(LoadError::PreparedManifest)?;
                    let start = self.i - 1;
                    let end = start + width;
                    if end > self.raw.len() {
                        return Err(LoadError::PreparedManifest);
                    }
                    let text = std::str::from_utf8(&self.raw[start..end])
                        .map_err(|_| LoadError::PreparedManifest)?;
                    out.push_str(text);
                    self.i = end;
                }
            }
        }
    }

    fn escape(&mut self) -> Result<char, LoadError> {
        match self.bump()? {
            b'"' => Ok('"'),
            b'\\' => Ok('\\'),
            b'/' => Ok('/'),
            b'b' => Ok('\u{0008}'),
            b'f' => Ok('\u{000c}'),
            b'n' => Ok('\n'),
            b'r' => Ok('\r'),
            b't' => Ok('\t'),
            b'u' => self.unicode_escape(),
            _ => Err(LoadError::PreparedManifest),
        }
    }

    fn unicode_escape(&mut self) -> Result<char, LoadError> {
        let mut unit = 0u32;
        for _ in 0..4 {
            unit = (unit << 4) | u32::from(hex(self.bump()?)?);
        }
        char::from_u32(unit).ok_or(LoadError::PreparedManifest)
    }

    fn u64(&mut self) -> Result<u64, LoadError> {
        self.ws();
        let start = self.i;
        if self.peek() == Some(b'0') {
            self.i += 1;
            if self.peek().is_some_and(|byte| byte.is_ascii_digit()) {
                return Err(LoadError::PreparedManifest);
            }
            return Ok(0);
        }
        let mut value = 0u64;
        let mut digits = 0u32;
        while self.peek().is_some_and(|byte| byte.is_ascii_digit()) {
            let digit = u64::from(self.bump()? - b'0');
            value = value
                .checked_mul(10)
                .and_then(|acc| acc.checked_add(digit))
                .ok_or(LoadError::PreparedManifest)?;
            digits += 1;
        }
        if digits == 0 || self.i == start {
            return Err(LoadError::PreparedManifest);
        }
        Ok(value)
    }

    fn skip(&mut self) -> Result<(), LoadError> {
        self.ws();
        match self.peek() {
            Some(b'"') => {
                self.string()?;
            }
            Some(b'{') => self.skip_object()?,
            Some(b'[') => self.skip_array()?,
            Some(b't') => self.literal(b"true")?,
            Some(b'f') => self.literal(b"false")?,
            Some(b'n') => self.literal(b"null")?,
            Some(b'-') | Some(b'0'..=b'9') => self.skip_number()?,
            _ => return Err(LoadError::PreparedManifest),
        }
        Ok(())
    }

    fn skip_object(&mut self) -> Result<(), LoadError> {
        self.eat(b'{')?;
        let mut first = true;
        loop {
            self.ws();
            if self.peek() == Some(b'}') {
                self.i += 1;
                return Ok(());
            }
            if !first {
                self.eat(b',')?;
            }
            first = false;
            self.string()?;
            self.eat(b':')?;
            self.skip()?;
        }
    }

    fn skip_array(&mut self) -> Result<(), LoadError> {
        self.eat(b'[')?;
        let mut first = true;
        loop {
            self.ws();
            if self.peek() == Some(b']') {
                self.i += 1;
                return Ok(());
            }
            if !first {
                self.eat(b',')?;
            }
            first = false;
            self.skip()?;
        }
    }

    fn skip_number(&mut self) -> Result<(), LoadError> {
        if self.peek() == Some(b'-') {
            self.i += 1;
        }
        let mut digits = 0u32;
        while self.peek().is_some_and(|byte| byte.is_ascii_digit()) {
            self.i += 1;
            digits += 1;
        }
        if digits == 0 {
            return Err(LoadError::PreparedManifest);
        }
        if self.peek() == Some(b'.') {
            self.i += 1;
            let mut fraction = 0u32;
            while self.peek().is_some_and(|byte| byte.is_ascii_digit()) {
                self.i += 1;
                fraction += 1;
            }
            if fraction == 0 {
                return Err(LoadError::PreparedManifest);
            }
        }
        if matches!(self.peek(), Some(b'e') | Some(b'E')) {
            self.i += 1;
            if matches!(self.peek(), Some(b'+') | Some(b'-')) {
                self.i += 1;
            }
            let mut exp = 0u32;
            while self.peek().is_some_and(|byte| byte.is_ascii_digit()) {
                self.i += 1;
                exp += 1;
            }
            if exp == 0 {
                return Err(LoadError::PreparedManifest);
            }
        }
        Ok(())
    }

    fn literal(&mut self, text: &[u8]) -> Result<(), LoadError> {
        if self.raw.get(self.i..self.i + text.len()) != Some(text) {
            return Err(LoadError::PreparedManifest);
        }
        self.i += text.len();
        Ok(())
    }

    fn eat(&mut self, byte: u8) -> Result<(), LoadError> {
        self.ws();
        if self.peek() != Some(byte) {
            return Err(LoadError::PreparedManifest);
        }
        self.i += 1;
        Ok(())
    }

    fn bump(&mut self) -> Result<u8, LoadError> {
        let byte = self.peek().ok_or(LoadError::PreparedManifest)?;
        self.i += 1;
        Ok(byte)
    }

    fn peek(&self) -> Option<u8> {
        self.raw.get(self.i).copied()
    }

    fn ws(&mut self) {
        while self.peek().is_some_and(|byte| byte.is_ascii_whitespace()) {
            self.i += 1;
        }
    }
}

fn hex(byte: u8) -> Result<u8, LoadError> {
    match byte {
        b'0'..=b'9' => Ok(byte - b'0'),
        b'a'..=b'f' => Ok(byte - b'a' + 10),
        b'A'..=b'F' => Ok(byte - b'A' + 10),
        _ => Err(LoadError::PreparedManifest),
    }
}

fn utf8_width(first: u8) -> Option<usize> {
    if first < 0x80 {
        Some(1)
    } else if first & 0b1110_0000 == 0b1100_0000 {
        Some(2)
    } else if first & 0b1111_0000 == 0b1110_0000 {
        Some(3)
    } else if first & 0b1111_1000 == 0b1111_0000 {
        Some(4)
    } else {
        None
    }
}
