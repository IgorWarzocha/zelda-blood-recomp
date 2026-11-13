// SPDX-License-Identifier: GPL-3.0-or-later
// Derived from Mars7x/echora 16a34a6ecc027faafc7b653a3ab115e437d0ec5a.
// See audio/vendor/echora/NOTICE and LICENSE.
//! Low-overhead OBU framing (AV1 spec sections 5.3 and 5.4).

use crate::av1_headers::Error;
use crate::av1_headers::bits::BitReader;

/// obu_type.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ObuType {
    SequenceHeader,
    TemporalDelimiter,
    FrameHeader,
    TileGroup,
    Metadata,
    Frame,
    RedundantFrameHeader,
    TileList,
    Padding,
    /// 0 and 9..=14.
    Reserved(u8),
}

impl ObuType {
    pub fn from_raw(value: u8) -> Self {
        match value {
            1 => Self::SequenceHeader,
            2 => Self::TemporalDelimiter,
            3 => Self::FrameHeader,
            4 => Self::TileGroup,
            5 => Self::Metadata,
            6 => Self::Frame,
            7 => Self::RedundantFrameHeader,
            8 => Self::TileList,
            15 => Self::Padding,
            other => Self::Reserved(other),
        }
    }
}

/// obu_header() with its optional obu_extension_header().
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ObuHeader {
    pub obu_type: ObuType,
    pub extension_flag: bool,
    pub has_size_field: bool,
    /// temporal_id and spatial_id; zero without an extension header.
    pub temporal_id: u8,
    pub spatial_id: u8,
}

impl ObuHeader {
    pub fn parse(r: &mut BitReader<'_>) -> Result<Self, Error> {
        if r.flag()? {
            return Err(Error::Invalid("obu_forbidden_bit set"));
        }
        let obu_type = ObuType::from_raw(r.f(4)? as u8);
        let extension_flag = r.flag()?;
        let has_size_field = r.flag()?;
        let _reserved = r.flag()?;
        let (mut temporal_id, mut spatial_id) = (0, 0);
        if extension_flag {
            temporal_id = r.f(3)? as u8;
            spatial_id = r.f(2)? as u8;
            let _reserved = r.f(3)?;
        }
        Ok(Self {
            obu_type,
            extension_flag,
            has_size_field,
            temporal_id,
            spatial_id,
        })
    }

    /// Whether the operating point selected by `operating_point_idc` keeps
    /// this OBU (section 7.5's drop_obu rule).
    pub fn in_operating_point(&self, operating_point_idc: u16) -> bool {
        if matches!(
            self.obu_type,
            ObuType::SequenceHeader | ObuType::TemporalDelimiter
        ) || operating_point_idc == 0
            || !self.extension_flag
        {
            return true;
        }
        let in_temporal = (operating_point_idc >> self.temporal_id) & 1 != 0;
        let in_spatial = (operating_point_idc >> (self.spatial_id + 8)) & 1 != 0;
        in_temporal && in_spatial
    }
}

/// One OBU inside a buffer.
#[derive(Clone, Copy, Debug)]
pub struct Obu<'a> {
    pub header: ObuHeader,
    /// Byte offset of the OBU's first header byte in the buffer it came from.
    pub offset: usize,
    /// Byte offset of the payload in that buffer.
    pub payload_offset: usize,
    pub payload: &'a [u8],
}

/// Parses one low-overhead OBU at `offset`; the OBU must carry obu_size.
fn parse_obu(data: &[u8], offset: usize) -> Result<Obu<'_>, Error> {
    let bytes = data.get(offset..).ok_or(Error::EndOfData)?;
    let mut r = BitReader::new(bytes);
    let header = ObuHeader::parse(&mut r)?;
    if !header.has_size_field {
        return Err(Error::Invalid("low-overhead OBU without obu_size"));
    }
    let obu_size = r.leb128()? as usize;
    let payload_offset = offset + r.position() / 8;
    let end = payload_offset
        .checked_add(obu_size)
        .ok_or(Error::EndOfData)?;
    if end > data.len() {
        return Err(Error::EndOfData);
    }
    Ok(Obu {
        header,
        offset,
        payload_offset,
        payload: &data[payload_offset..end],
    })
}

/// Iterates over the OBUs of a low-overhead bitstream (section 5.2), as in
/// IVF, MP4 and Matroska samples: every OBU carries obu_size.
#[derive(Clone, Debug)]
pub struct ObuIter<'a> {
    data: &'a [u8],
    offset: usize,
    failed: bool,
}

impl<'a> ObuIter<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            offset: 0,
            failed: false,
        }
    }
}

impl<'a> Iterator for ObuIter<'a> {
    type Item = Result<Obu<'a>, Error>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.failed || self.offset >= self.data.len() {
            return None;
        }
        match parse_obu(self.data, self.offset) {
            Ok(obu) => {
                self.offset = obu.payload_offset + obu.payload.len();
                Some(Ok(obu))
            }
            Err(e) => {
                self.failed = true;
                Some(Err(e))
            }
        }
    }
}
