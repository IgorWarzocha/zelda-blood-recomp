use super::*;

pub(in crate::adpcm) fn encode(work: &Workload) -> Vec<u8> {
    let mut out = b"ADPCM001".to_vec();
    for value in [
        work.voice,
        work.source_rate,
        work.output_rate as u32,
        work.frames as u32,
        work.cases.len() as u32,
    ] {
        out.extend(value.to_le_bytes());
    }
    for c in &work.cases {
        cursor(&mut out, c.before);
        let w = c.wave;
        for value in [w.address, w.size] {
            out.extend(value.to_le_bytes());
        }
        for value in [w.start, w.end] {
            out.extend(value.to_le_bytes());
        }
        out.extend([w.looped, w.end_of_stream, w.sent, w.pad]);
        out.extend(w.loop_count.to_le_bytes());
        for value in [w.context_address, w.context_size] {
            out.extend(value.to_le_bytes());
        }
        for value in [w.loop_start, w.loop_end] {
            out.extend(value.to_le_bytes());
        }
        out.extend((c.slot as u32).to_le_bytes());
        for value in [c.index, c.extra] {
            out.extend(value.to_le_bytes());
        }
        cursor(&mut out, c.after);
        out.extend(c.output.to_bits().to_le_bytes());
    }
    out.extend((work.regions.len() as u32).to_le_bytes());
    for (address, bytes) in &work.regions {
        out.extend(address.to_le_bytes());
        out.extend((bytes.len() as u32).to_le_bytes());
        out.extend(bytes);
    }
    out
}

fn cursor(out: &mut Vec<u8>, c: Cursor) {
    out.extend(c.h1.to_le_bytes());
    out.extend(c.h2.to_le_bytes());
    out.extend(c.buffer.to_le_bytes());
    out.extend(c.at.to_le_bytes());
}

#[cfg(feature = "adpcm-perf")]
pub(in crate::adpcm) fn decode(bytes: &[u8]) -> Result<Workload, String> {
    struct Input<'a>(&'a [u8]);
    impl Input<'_> {
        fn take<const N: usize>(&mut self) -> Result<[u8; N], String> {
            let head = self.0.get(..N).ok_or("truncated ADPCM capture")?;
            let value = head.try_into().unwrap();
            self.0 = &self.0[N..];
            Ok(value)
        }
        fn u32(&mut self) -> Result<u32, String> {
            Ok(u32::from_le_bytes(self.take()?))
        }
        fn u64(&mut self) -> Result<u64, String> {
            Ok(u64::from_le_bytes(self.take()?))
        }
        fn cursor(&mut self) -> Result<Cursor, String> {
            Ok(Cursor {
                h1: i16::from_le_bytes(self.take()?),
                h2: i16::from_le_bytes(self.take()?),
                buffer: self.u32()? as i32,
                at: self.u64()?,
            })
        }
    }
    let mut i = Input(bytes);
    if i.take::<8>()? != *b"ADPCM001" {
        return Err("unsupported ADPCM capture version".into());
    }
    let (voice, source_rate, output_rate, frames, count) = (
        i.u32()?,
        i.u32()?,
        i.u32()? as i32,
        i.u32()? as usize,
        i.u32()? as usize,
    );
    if count == 0 || count > 1_000_000 {
        return Err("invalid actual decoder call count".into());
    }
    let mut cases = Vec::with_capacity(count);
    for _ in 0..count {
        let before = i.cursor()?;
        let mut wave = WaveBuffer {
            address: i.u64()?,
            size: i.u64()?,
            start: i.u32()? as i32,
            end: i.u32()? as i32,
            ..Default::default()
        };
        let flags = i.take::<4>()?;
        wave.looped = flags[0];
        wave.end_of_stream = flags[1];
        wave.sent = flags[2];
        wave.pad = flags[3];
        wave.loop_count = i.u32()? as i32;
        wave.context_address = i.u64()?;
        wave.context_size = i.u64()?;
        wave.loop_start = i.u32()? as i32;
        wave.loop_end = i.u32()? as i32;
        let slot = i.u32()? as usize;
        let index = i.u64()?;
        let extra = i.u64()?;
        let after = i.cursor()?;
        let output = f32::from_bits(i.u32()?);
        if slot >= 4 || wave.address == 0 || extra == 0 || index == u64::MAX {
            return Err("invalid captured decoder arguments".into());
        }
        cases.push(Case {
            before,
            wave,
            slot,
            index,
            extra,
            after,
            output,
        });
    }
    let count = i.u32()? as usize;
    if count == 0 || count > 1_000_000 {
        return Err("invalid captured region count".into());
    }
    let mut regions = Vec::with_capacity(count);
    for _ in 0..count {
        let address = i.u64()?;
        let length = i.u32()? as usize;
        let data =
            i.0.get(..length)
                .ok_or("truncated ADPCM captured region")?
                .to_vec();
        i.0 = &i.0[length..];
        if address == 0 || length == 0 || address.checked_add(length as u64).is_none() {
            return Err("invalid captured memory interval".into());
        }
        regions.push((address, data));
    }
    if !i.0.is_empty() {
        return Err("trailing ADPCM capture bytes".into());
    }
    Ok(Workload {
        voice,
        source_rate,
        output_rate,
        frames,
        cases,
        regions,
    })
}
