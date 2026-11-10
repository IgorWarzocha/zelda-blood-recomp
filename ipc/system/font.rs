//! `nn::pl` shared-font replies from `runtime/ov_system.c`.

use std::io::Read;
use std::path::Path;

use crate::Error;

pub const TYPES: usize = 6;
pub const BFTTF_MAGIC: u32 = 0x7f9a_0218;
pub const LOAD_STATE_LOADED: u64 = 1;

pub const FILES: [&str; TYPES] = [
    "0-standard.bfttf",
    "1-chinese-simplified.bfttf",
    "2-chinese-simplified-extension.bfttf",
    "3-chinese-traditional.bfttf",
    "4-korean.bfttf",
    "5-nintendo-extension.bfttf",
];

/// Decoded font size of a BFTTF image, or 0 when it is not one.
pub fn bfttf_size(bytes: &[u8]) -> u64 {
    if bytes.len() < 12 {
        return 0;
    }
    let key = be32(&bytes[..4]) ^ BFTTF_MAGIC;
    let size = be32(&bytes[4..8]) ^ key;
    let first = be32(&bytes[8..12]) ^ key;
    if u64::from(size) + 8 == bytes.len() as u64 && (first == 0x0001_0000 || first == 0x4f54_544f) {
        u64::from(size)
    } else {
        0
    }
}

fn be32(bytes: &[u8]) -> u32 {
    u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

#[derive(Clone, Debug, Default)]
pub struct Fonts {
    files: [Option<Vec<u8>>; TYPES],
    sizes: [u64; TYPES],
}

impl Fonts {
    pub fn install() -> Self {
        Self::default()
    }

    /// Always loaded for a known type. An unknown type stops, as in the C override.
    pub fn load_state(&self, font_type: i32) -> Result<u64, Error> {
        self.check_type(font_type, "GetSharedFontLoadState")?;
        Ok(LOAD_STATE_LOADED)
    }

    pub fn address<'a>(&'a mut self, dir: &Path, font_type: i32) -> Result<&'a [u8], Error> {
        self.load(dir, font_type, "GetSharedFontAddress")?;
        let file = self.files[font_type as usize]
            .as_ref()
            .ok_or(Error::Fatal("nn::pl: shared font is not a BFTTF font"))?;
        Ok(&file[8..])
    }

    pub fn size(&mut self, dir: &Path, font_type: i32) -> Result<u64, Error> {
        self.load(dir, font_type, "GetSharedFontSize")?;
        Ok(self.sizes[font_type as usize])
    }

    /// Complete checked BFTTF image, including its eight-byte header.
    pub fn file(&mut self, dir: &Path, font_type: i32) -> Result<&[u8], Error> {
        self.load(dir, font_type, "GetSharedFontAddress")?;
        self.files[font_type as usize]
            .as_deref()
            .ok_or(Error::Fatal("nn::pl: shared font is not a BFTTF font"))
    }

    fn check_type(&self, font_type: i32, function: &'static str) -> Result<usize, Error> {
        if font_type < 0 || font_type as usize >= TYPES {
            let _ = function;
            return Err(Error::Fatal("nn::pl: invalid shared font type"));
        }
        Ok(font_type as usize)
    }

    fn load(&mut self, dir: &Path, font_type: i32, function: &'static str) -> Result<(), Error> {
        let index = self.check_type(font_type, function)?;
        if self.files[index].is_some() {
            return Ok(());
        }
        let path = dir.join(FILES[index]);
        let file = std::fs::File::open(&path).map_err(|_| {
            Error::Fatal("nn::pl: no shared font (needed for Chinese and Korean text)")
        })?;
        let len = file
            .metadata()
            .map_err(|_| Error::Fatal("nn::pl: shared font size"))?
            .len();
        if !(12..=(64 << 20)).contains(&len) {
            return Err(Error::Fatal("nn::pl: shared font size"));
        }
        let mut bytes = Vec::with_capacity(len as usize);
        file.take((64 << 20) + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| Error::Fatal("nn::pl: shared font read failed"))?;
        if bytes.len() as u64 != len {
            return Err(Error::Fatal("nn::pl: shared font changed while loading"));
        }
        let size = bfttf_size(&bytes);
        if size == 0 {
            return Err(Error::Fatal("nn::pl: shared font is not a BFTTF font"));
        }
        self.sizes[index] = size;
        self.files[index] = Some(bytes);
        Ok(())
    }
}
