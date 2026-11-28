//! Guest custom-effect AUX and capture exchange. No microphone or host device.
//! Contracts follow `audio_mixer.c::mix_aux` and `mix_capture`.

mod ring;

use std::ops::Range;

use crate::audren::{AuxParam, EffectIn, MixIn};
use crate::{Error, GuestMemory};
use ring::Ring;

pub(crate) fn apply(
    buf: &mut [f32],
    frame: usize,
    offset: &[i32],
    mix_id: i32,
    mixes: &[MixIn],
    effect: &EffectIn,
    memory: &mut GuestMemory,
) -> Result<(), Error> {
    let param: AuxParam = crate::wire_copy::read_wire(&effect.specific)?;
    let capture = effect.kind == 8;
    if param.send_info == 0
        || (!capture && param.return_info == 0)
        || param.capacity == 0
        || param.channels == 0
    {
        return Ok(());
    }
    if param.channels > 24
        || param.capacity > 16 * 1024 * 1024
        || frame == 0
        || frame > crate::voice::MAX_FRAME
    {
        return Err(Error::Rejected("audio auxiliary effect dimensions"));
    }
    let send = Ring::open(memory, param.send_info, param.capacity)?;
    let mix = Mix::new(buf.len(), frame, offset, mix_id, mixes)?;
    if capture {
        capture_mix(buf, &mix, &param, effect.enabled != 0, &send, memory)
    } else {
        let ret = Ring::open(memory, param.return_info, param.capacity)?;
        auxiliary_mix(buf, &mix, &param, effect.enabled != 0, &send, &ret, memory)
    }
}

struct Mix {
    frame: usize,
    base: usize,
    channels: usize,
    len: usize,
}

impl Mix {
    fn new(
        len: usize,
        frame: usize,
        offsets: &[i32],
        id: i32,
        mixes: &[MixIn],
    ) -> Result<Self, Error> {
        let index = usize::try_from(id).map_err(|_| Error::Rejected("audio auxiliary mix id"))?;
        let base = offsets
            .get(index)
            .and_then(|&n| usize::try_from(n).ok())
            .ok_or(Error::Rejected("audio auxiliary mix offset"))?;
        let channels = mixes
            .get(index)
            .and_then(|mix| usize::try_from(mix.buffer_count).ok())
            .ok_or(Error::Rejected("audio auxiliary mix buffers"))?;
        Ok(Self {
            frame,
            base,
            channels,
            len,
        })
    }

    fn channel(&self, channel: u8) -> Result<Range<usize>, Error> {
        if usize::from(channel) >= self.channels {
            return Err(Error::Rejected("audio auxiliary effect mix buffer"));
        }
        let start = self
            .base
            .checked_add(usize::from(channel))
            .and_then(|n| n.checked_mul(self.frame))
            .ok_or(Error::Rejected("audio auxiliary mix buffer overflow"))?;
        let end = start
            .checked_add(self.frame)
            .filter(|&end| end <= self.len)
            .ok_or(Error::Rejected("audio auxiliary mix buffer range"))?;
        Ok(start..end)
    }
}

fn auxiliary_mix(
    buf: &mut [f32],
    mix: &Mix,
    param: &AuxParam,
    enabled: bool,
    send: &Ring,
    ret: &Ring,
    memory: &mut GuestMemory,
) -> Result<(), Error> {
    let wr = send.dsp(memory, 1)?;
    let read = ret.dsp(memory, 0)?;
    let total = param.channels * mix.frame as u32;
    for channel in 0..param.channels as usize {
        let input = mix.channel(param.input[channel])?;
        let output = mix.channel(param.output[channel])?;
        if !enabled {
            buf.copy_within(input, output.start);
            continue;
        }
        let w = u64::from(wr) + (channel * mix.frame) as u64;
        let at = u64::from(read) + (channel * mix.frame) as u64;
        let samples: Vec<i32> = buf[input.clone()]
            .iter()
            .map(|&sample| (f64::from(sample) * 32768.0).trunc() as i32)
            .collect();
        for (sample, &quantized) in buf[input].iter_mut().zip(&samples) {
            *sample = quantized as f32 / 32768.0;
        }
        if w <= u64::from(param.capacity) {
            send.write(memory, w as u32, &samples)?;
        }
        if at <= u64::from(param.capacity) {
            let returned = ret.read(memory, at as u32, mix.frame)?;
            for (output, sample) in buf[output].iter_mut().zip(returned) {
                *output = sample as f32 / 32768.0;
            }
        } else {
            // Reference SDK out-of-window return-ring behaviour, not a DSP fallback.
            buf[output].fill(0.0);
        }
        if channel + 1 == param.channels as usize {
            if w <= u64::from(param.capacity) {
                send.publish(memory, 1, (wr + total) % param.capacity)?;
            }
            if at <= u64::from(param.capacity) {
                ret.publish(memory, 0, (read + total) % param.capacity)?;
            }
        }
    }
    if !enabled {
        send.reset(memory)?;
        ret.reset(memory)?;
    }
    Ok(())
}

fn capture_mix(
    buf: &mut [f32],
    mix: &Mix,
    param: &AuxParam,
    enabled: bool,
    send: &Ring,
    memory: &mut GuestMemory,
) -> Result<(), Error> {
    if !enabled {
        return send.reset(memory);
    }
    let wr = send.dsp(memory, 1)?;
    let total = param.channels * mix.frame as u32;
    for channel in 0..param.channels as usize {
        let input = mix.channel(param.input[channel])?;
        let at = u64::from(wr) + (channel * mix.frame) as u64;
        let samples: Vec<i32> = buf[input.clone()]
            .iter()
            .map(|&sample| {
                let scaled = (f64::from(sample) * 32768.0).trunc();
                if scaled.is_finite() { scaled as i32 } else { 0 }
            })
            .collect();
        for (sample, &quantized) in buf[input].iter_mut().zip(&samples) {
            *sample = quantized as f32 / 32768.0;
        }
        if at <= u64::from(param.capacity) {
            send.write(memory, at as u32, &samples)?;
        }
    }
    if u64::from(wr) + (param.channels as usize - 1) as u64 * mix.frame as u64
        <= u64::from(param.capacity)
    {
        if send.dsp(memory, 3)?.wrapping_sub(send.cpu(memory, 3)?) >= param.capacity {
            send.add_counter(memory, 2, total)?;
        }
        send.publish(memory, 1, (wr + total) % param.capacity)?;
        send.add_counter(memory, 3, total)?;
    }
    Ok(())
}
