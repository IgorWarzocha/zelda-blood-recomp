//! Original NVN task/mesh control and paired task layout. No lowered ABI input.
use crate::{Error, Stage};

#[derive(Clone)]
pub(crate) struct Info {
    pub task: bool,
    pub paired_task: bool,
    pub payload_words: u32,
    pub threads: u32,
    pub vertices: u32,
    pub primitives: u32,
    pub indices: u32,
    pub vertex_lines: Vec<u32>,
    pub primitive_lines: Vec<u32>,
}

fn short(bytes: &[u8], at: usize) -> Result<u32, Error> {
    Ok(u32::from(u16::from_le_bytes(
        bytes
            .get(at..at + 2)
            .ok_or(Error::Control)?
            .try_into()
            .unwrap(),
    )))
}
fn word(bytes: &[u8], at: usize) -> Result<u32, Error> {
    Ok(u32::from_le_bytes(
        bytes
            .get(at..at + 4)
            .ok_or(Error::Code)?
            .try_into()
            .unwrap(),
    ))
}
fn lines(sph: &[u8]) -> Result<Vec<u32>, Error> {
    if sph.len() != 80 || short(sph, 72)? & 0xf7ff != 0 {
        return Err(Error::Control);
    }
    let mut lines = Vec::new();
    if sph[52] & 0x80 != 0 {
        lines.push(23);
    }
    for bit in 0..8 {
        if sph[53] & (1 << bit) != 0 {
            lines.push(24 + bit);
        }
    }
    for component in 0..128 {
        if sph[54 + component / 8] & (1 << (component % 8)) != 0 {
            lines.push(32 + component as u32);
        }
    }
    Ok(lines)
}
impl Info {
    pub fn parse(
        control: &[u8],
        code: &[u8],
        task: Option<(&[u8], &[u8])>,
        stage: Stage,
    ) -> Result<Self, Error> {
        let is_task = stage == Stage::Task;
        let task_control = if is_task {
            Some(control)
        } else {
            task.map(|t| t.0)
        };
        let payload_words = if let Some(task) = task_control {
            if task.get(0x56) != Some(&6) {
                return Err(Error::Control);
            }
            let passed = short(task, 0x5a)?.div_ceil(128).max(1);
            let total = passed + short(task, 0x5c)?.div_ceil(128);
            if total > 511 {
                return Err(Error::Control);
            }
            total * 32
        } else {
            32
        };
        let vertices = if is_task { 0 } else { short(control, 0x60)? };
        let primitives = if is_task { 0 } else { short(control, 0x62)? };
        if !is_task && (vertices == 0 || vertices > 511 || primitives == 0 || primitives > 1023) {
            return Err(Error::Control);
        }
        let vertex_lines = if is_task {
            Vec::new()
        } else {
            lines(code.get(..80).ok_or(Error::Code)?)?
        };
        let primitive_lines = if !is_task && short(control, 0x68)? != 0 {
            let at = word(control, 0x64)? as usize;
            if at % 256 != 0 {
                return Err(Error::Control);
            }
            let header = word(code, at)?;
            if header & 31 != 1
                || (header >> 5) & 31 != 4
                || (header >> 10) & 15 != 4
                || header & (1 << 24) == 0
            {
                return Err(Error::Control);
            }
            lines(code.get(at..at + 80).ok_or(Error::Code)?)?
        } else {
            Vec::new()
        };
        Ok(Self {
            task: is_task,
            paired_task: !is_task && task.is_some(),
            payload_words,
            threads: (short(control, 0x58)? & 63).max(1),
            vertices,
            primitives,
            indices: match control.get(0x5f).copied().unwrap_or(0) {
                1 => 1,
                2 => 2,
                _ => 3,
            },
            vertex_lines,
            primitive_lines,
        })
    }
    pub fn primitive_base(&self) -> u32 {
        self.vertices.div_ceil(32) * self.vertex_lines.len() as u32 * 32
    }
    pub fn attribute_words(&self) -> u32 {
        (self.primitive_base()
            + self.primitives.div_ceil(32) * self.primitive_lines.len() as u32 * 32)
            .max(1)
    }
    pub fn map_words(&self) -> u32 {
        4 + self.indices * self.primitives
    }
}
