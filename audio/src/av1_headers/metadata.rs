// SPDX-License-Identifier: GPL-3.0-or-later
// Derived from Mars7x/echora 16a34a6ecc027faafc7b653a3ab115e437d0ec5a.
// See audio/vendor/echora/NOTICE and LICENSE.
//! metadata_obu() of AV1 spec section 5.8. HDR metadata is parsed; other
//! types keep their payload.

use crate::av1_headers::Error;
use crate::av1_headers::bits::BitReader;

/// A metadata OBU.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Metadata {
    /// METADATA_TYPE_HDR_CLL.
    ContentLightLevel { max_cll: u16, max_fall: u16 },
    /// METADATA_TYPE_HDR_MDCV: chromaticities in 0.16 fixed point,
    /// luminance in 24.8 (max) and 18.14 (min).
    MasteringDisplay {
        primary_chromaticity_x: [u16; 3],
        primary_chromaticity_y: [u16; 3],
        white_point_chromaticity_x: u16,
        white_point_chromaticity_y: u16,
        luminance_max: u32,
        luminance_min: u32,
    },
    /// Any other type (scalability, ITU-T T.35, timecode, unregistered),
    /// with the payload after metadata_type.
    Other {
        metadata_type: u64,
        payload: Vec<u8>,
    },
}

impl Metadata {
    pub fn parse(payload: &[u8]) -> Result<Self, Error> {
        let mut r = BitReader::new(payload);
        let metadata_type = r.leb128()?;
        Ok(match metadata_type {
            1 => Self::ContentLightLevel {
                max_cll: r.f(16)? as u16,
                max_fall: r.f(16)? as u16,
            },
            2 => {
                let mut x = [0; 3];
                let mut y = [0; 3];
                for i in 0..3 {
                    x[i] = r.f(16)? as u16;
                    y[i] = r.f(16)? as u16;
                }
                Self::MasteringDisplay {
                    primary_chromaticity_x: x,
                    primary_chromaticity_y: y,
                    white_point_chromaticity_x: r.f(16)? as u16,
                    white_point_chromaticity_y: r.f(16)? as u16,
                    luminance_max: r.f(32)?,
                    luminance_min: r.f(32)?,
                }
            }
            _ => Self::Other {
                metadata_type,
                payload: payload[r.position() / 8..].to_vec(),
            },
        })
    }
}
