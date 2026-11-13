use crate::error::Error;
use crate::instruction::Word;
use crate::interface::{DriverKind, DriverLayout, ProgramInfo};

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

#[derive(Clone)]
pub(crate) struct Guest {
    pub stage: Stage,
    pub words: Vec<Word>,
    pub local_size: [u32; 3],
    pub info: ProgramInfo,
    pub mesh: Option<crate::mesh_info::Info>,
    pub fragment_interpolation: [u8; 32],
}

fn word_at(bytes: &[u8], offset: usize) -> Option<u32> {
    let bytes = bytes.get(offset..offset + 4)?;
    Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

pub fn inspect(control: &[u8], code: &[u8]) -> Result<ProgramInfo, Error> {
    if word_at(control, 0) != Some(0x9876_1234) || word_at(control, 4) != Some(0xc9) {
        return Err(Error::Control);
    }
    let length = word_at(control, 0x38).ok_or(Error::Control)? as usize;
    if length > code.len() || length < 16 || !length.is_multiple_of(16) {
        return Err(Error::Code);
    }
    let header_word = word_at(code, 0).ok_or(Error::Code)?;
    let graphics = matches!(header_word & 31, 1 | 2) && (header_word >> 5) & 31 == 4;
    let native_kind = control.get(0x56).copied().ok_or(Error::Control)?;
    let (stage, header, local_size) = if graphics {
        if length <= 0x80 {
            return Err(Error::Code);
        }
        let kind = (header_word >> 10) & 15;
        let stage = match (native_kind, kind) {
            (6, _) => Stage::Task,
            (7, _) => Stage::Mesh,
            (_, 1) => Stage::Vertex,
            (_, 2) => Stage::TessControl,
            (_, 3) => Stage::TessEval,
            (_, 4) => Stage::Geometry,
            (_, 5) => Stage::Fragment,
            _ => return Err(Error::Code),
        };
        let local = if matches!(stage, Stage::Task | Stage::Mesh) {
            [u32::from(control[0x58] & 63).max(1), 1, 1]
        } else {
            [1, 1, 1]
        };
        (stage, 0x80, local)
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
    let constants_offset = word_at(control, 0x40).ok_or(Error::Control)?;
    let constants_end = word_at(control, 0x44).ok_or(Error::Control)?;
    if constants_end < constants_offset || constants_end as usize > code.len() {
        return Err(Error::Code);
    }
    let driver = if graphics {
        DriverLayout {
            kind: DriverKind::Graphics {
                storage_byte: match stage {
                    Stage::Vertex => 0x110,
                    Stage::Fragment => 0x510,
                    Stage::Geometry => 0x410,
                    Stage::Task => 0x670,
                    Stage::Mesh => 0x770,
                    _ => 0x310,
                },
            },
            roots: [0; 8],
            uniform_buffers: 16,
            storage_buffers: 16,
            textures: 32,
            images: 32,
        }
    } else {
        DriverLayout {
            kind: DriverKind::Compute,
            roots: control
                .get(0xa9..0xb1)
                .ok_or(Error::Control)?
                .try_into()
                .unwrap(),
            uniform_buffers: *control.get(0xb1).ok_or(Error::Control)?,
            storage_buffers: *control.get(0xb2).ok_or(Error::Control)?,
            textures: *control.get(0xb3).ok_or(Error::Control)?,
            images: *control.get(0xb6).ok_or(Error::Control)?,
        }
    };
    let local_bytes = if graphics {
        (4..16)
            .step_by(4)
            .try_fold(0u32, |sum, at| {
                sum.checked_add(word_at(code, at)? & 0x00ff_ffff)
            })
            .ok_or(Error::Code)?
    } else {
        0
    };
    Ok(ProgramInfo {
        stage,
        local_size,
        local_bytes,
        shared_bytes: if stage == Stage::Compute {
            word_at(control, 0x64).ok_or(Error::Control)?
        } else {
            0
        },
        constants_offset,
        constants_bytes: constants_end - constants_offset,
        driver,
        fragment_mask: if stage == Stage::Fragment {
            word_at(code, 72).ok_or(Error::Code)?
        } else {
            0
        },
        fragment_depth: stage == Stage::Fragment && word_at(code, 76).ok_or(Error::Code)? & 2 != 0,
        fragment_sample_mask: stage == Stage::Fragment
            && word_at(code, 76).ok_or(Error::Code)? & 1 != 0,
        output_topology: if graphics {
            (word_at(code, 12).ok_or(Error::Code)? >> 24) & 15
        } else {
            0
        },
        max_output_vertices: if graphics {
            word_at(code, 16).ok_or(Error::Code)? & 4095
        } else {
            0
        },
        invocations: if graphics {
            (word_at(code, 8).ok_or(Error::Code)? >> 24).max(1)
        } else {
            1
        },
    })
}

pub(crate) fn decode(control: &[u8], code: &[u8]) -> Result<Guest, Error> {
    let info = inspect(control, code)?;
    let length = word_at(control, 0x38).ok_or(Error::Control)? as usize;
    let header_word = word_at(code, 0).ok_or(Error::Code)?;
    let graphics = matches!(header_word & 31, 1 | 2) && (header_word >> 5) & 31 == 4;
    let header = if graphics { 0x80 } else { 0 };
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
        stage: info.stage,
        words,
        local_size: info.local_size,
        info,
        mesh: None,
        fragment_interpolation: std::array::from_fn(|location| {
            if info.stage != Stage::Fragment {
                return 0;
            }
            code[24 + location]
        }),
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
