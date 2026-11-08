//! Device downmix and the circular PCM16 sink. The sink half of `audio_mixer_render`.

use crate::audren::{MixIn, SinkIn, SinkKind};
use crate::guest::GuestMemory;
use crate::wire_read::{u32_at, u64_at};
use crate::Error;

#[derive(Clone, Debug, Default)]
pub struct SinkCursor {
    pub address: u64,
    pub size: u32,
    pub offset: u32,
    pub previous: u32,
    pub written: u32,
}

impl SinkCursor {
    pub fn clear(&mut self) {
        *self = Self {
            address: 0,
            size: 0,
            offset: 0,
            previous: 0,
            written: 0,
        };
    }
}

pub fn write(
    buf: &mut [f32],
    frame: usize,
    nbuf: i32,
    mixes: &[MixIn],
    sinks: &[SinkIn],
    cursors: &mut [SinkCursor],
    memory: &mut GuestMemory,
    reported: &mut u32,
) -> Result<bool, Error> {
    let mut device = None;
    let mut circular = false;
    for (index, sink) in sinks.iter().enumerate() {
        let cursor = &mut cursors[index];
        if sink.in_use == 0 {
            cursor.clear();
            continue;
        }
        if sink.kind != SinkKind::Circular as u8 {
            cursor.clear();
        }
        if sink.kind == SinkKind::Device as u8 && device.is_none() {
            device = Some(sink);
        } else if sink.kind == SinkKind::Circular as u8 {
            write_circular(buf, frame, nbuf, mixes, sink, cursor, memory)?;
            circular = true;
        }
    }
    if device.is_none() && !circular {
        *reported |= 1 << 5;
    }
    Ok(device.is_some())
}

fn write_circular(
    buf: &[f32],
    frame: usize,
    nbuf: i32,
    mixes: &[MixIn],
    sink: &SinkIn,
    cursor: &mut SinkCursor,
    memory: &mut GuestMemory,
) -> Result<(), Error> {
    let address = u64_at(&sink.name, 0)?;
    let size = u32_at(&sink.name, 8)?;
    let channels = u32_at(&sink.name, 12)?;
    let format = sink.name.get(24).copied().unwrap_or(0);
    if address == 0 || size == 0 {
        return Ok(());
    }
    if !(1..=6).contains(&channels) || format != 2 || size > 256 * 1024 * 1024 || size % 2 != 0 {
        return Err(Error::Rejected("circular audio sink parameters"));
    }
    if cursor.address != address || cursor.size != size {
        *cursor = SinkCursor {
            address,
            size,
            offset: 0,
            previous: 0,
            written: 0,
        };
    }
    let mut at = cursor.offset;
    let gain = if !mixes.is_empty() && mixes[0].in_use != 0 {
        mixes[0].volume
    } else {
        1.0
    };
    for channel in 0..channels as usize {
        let input = sink.name[28 + channel];
        if i32::from(input) >= nbuf {
            return Err(Error::Rejected("circular audio sink input index"));
        }
        let start = input as usize * frame;
        for sample in &buf[start..start + frame] {
            let scaled = *sample * gain * 32768.0;
            let value = if !scaled.is_finite() {
                0
            } else if scaled >= 32767.0 {
                32767
            } else if scaled <= -32768.0 {
                -32768
            } else {
                scaled as i16
            };
            memory.write(address + u64::from(at), &value.to_le_bytes())?;
            at = (at + 2) % size;
        }
    }
    cursor.written = cursor.previous;
    cursor.previous = cursor.offset;
    cursor.offset = at;
    Ok(())
}

pub fn downmix(
    buf: &[f32],
    frame: usize,
    nbuf: i32,
    sink: &SinkIn,
    mix_volume: f32,
    host: f32,
    device: f32,
) -> Vec<f32> {
    let mut interleaved = vec![0.0; frame * 2];
    let count = sink.input_count;
    if !(1..=6).contains(&count) {
        return interleaved;
    }
    let gain = host * device * mix_volume;
    let channel = |index: u32| -> Vec<f32> {
        let which = sink.inputs.get(index as usize).copied().unwrap_or(-1);
        if which < 0 || i32::from(which) >= nbuf {
            return vec![0.0; frame];
        }
        let start = which as usize * frame;
        buf[start..start + frame].to_vec()
    };
    let front = if sink.downmix_enabled != 0 {
        sink.downmix[0]
    } else {
        1.0
    };
    let center = if sink.downmix_enabled != 0 {
        sink.downmix[1]
    } else {
        0.7071
    };
    let surround = if sink.downmix_enabled != 0 {
        sink.downmix[2]
    } else {
        0.7071
    };
    let ch: Vec<Vec<f32>> = (0..count).map(channel).collect();
    for sample in 0..frame {
        let (left, right) = if count >= 6 {
            let c = ch[2][sample];
            (
                front * ch[0][sample] + center * c + surround * ch[4][sample],
                front * ch[1][sample] + center * c + surround * ch[5][sample],
            )
        } else if count >= 2 {
            (ch[0][sample], ch[1][sample])
        } else {
            (ch[0][sample], ch[0][sample])
        };
        interleaved[2 * sample] = (left * gain).clamp(-1.0, 1.0);
        interleaved[2 * sample + 1] = (right * gain).clamp(-1.0, 1.0);
    }
    interleaved
}
