//! Exact-variant V4 adds address-free shading-rate palette pipeline state.
//! V2 decoding is retained only for proven zero-bindless migration.
use super::{Error, Recipe, Snapshot, v};

impl Recipe {
    pub(super) fn encode(&self) -> Vec<u8> {
        let mut out = Writer(Vec::new());
        let s = &self.state;
        out.u32(self.primitive as u32);
        out.u32(self.negative_one_to_one as u32);
        out.u32(self.sources.len() as u32);
        for id in &self.sources {
            out.0.extend_from_slice(id);
        }
        for value in s.blend {
            out.u64(value);
        }
        for value in [s.color, s.channel_mask, s.polygon, s.sample_mask] {
            out.u32(value);
        }
        out.u64(s.depth);
        for face in s.stencil {
            for value in face {
                out.u32(value);
            }
        }
        for value in s.polygon_offset {
            out.u32(value.to_bits());
        }
        for value in s.blend_color {
            out.u32(value.to_bits());
        }
        out.u32(s.line_width.to_bits());
        for value in [
            s.alpha_to_coverage,
            s.depth_clamp,
            s.discard,
            s.restart.is_some(),
        ] {
            out.u32(value as u32);
        }
        out.u32(self.colors.len() as u32);
        for format in &self.colors {
            out.u32(format.as_raw() as u32);
        }
        out.u32(self.depth.as_raw() as u32);
        out.u32(self.stencil.as_raw() as u32);
        out.u32(self.bindings.len() as u32);
        for binding in &self.bindings {
            for value in [
                binding.binding,
                binding.stride,
                binding.input_rate.as_raw() as u32,
            ] {
                out.u32(value);
            }
        }
        out.u32(self.attributes.len() as u32);
        for attribute in &self.attributes {
            for value in [
                attribute.location,
                attribute.binding,
                attribute.format.as_raw() as u32,
                attribute.offset,
            ] {
                out.u32(value);
            }
        }
        if let Some(stages) = &self.native_counts {
            out.u32(stages.len() as u32);
            for counts in stages {
                out.u32(counts.len() as u32);
                for c in counts {
                    for value in [
                        c.slot as u32,
                        u32::from(c.word),
                        u32::from(c.sampler_type),
                        u32::from(c.format),
                        u32::from(c.separate),
                        c.count,
                    ] {
                        out.u32(value);
                    }
                }
            }
        }
        out.u32(s.shading_rate.bound as u32);
        out.u32(s.shading_rate.viewport as u32);
        for palette in s.shading_rate.palettes {
            out.u64(palette);
        }
        out.0
    }

    pub(super) fn decode(bytes: &[u8], has_counts: bool, has_rates: bool) -> Result<Self, Error> {
        let mut input = Reader(bytes);
        let primitive = input.u32()? as i32;
        let negative_one_to_one = input.boolean()?;
        let count = input.count(4)?;
        if count == 0 {
            return Err(bad_data());
        }
        let mut sources = Vec::new();
        for _ in 0..count {
            sources.push(input.take::<32>()?);
        }
        if sources.iter().any(|id| *id == [0; 32]) {
            return Err(bad_data());
        }
        let mut state = Snapshot::default();
        for value in &mut state.blend {
            *value = input.u64()?;
        }
        state.color = input.u32()?;
        state.channel_mask = input.u32()?;
        state.polygon = input.u32()?;
        state.sample_mask = input.u32()?;
        state.depth = input.u64()?;
        for face in &mut state.stencil {
            for value in face {
                *value = input.u32()?;
            }
        }
        for value in &mut state.polygon_offset {
            *value = f32::from_bits(input.u32()?);
        }
        for value in &mut state.blend_color {
            *value = f32::from_bits(input.u32()?);
        }
        state.line_width = f32::from_bits(input.u32()?);
        state.alpha_to_coverage = input.boolean()?;
        state.depth_clamp = input.boolean()?;
        state.discard = input.boolean()?;
        state.restart = input.boolean()?.then_some(0);
        let mut colors = Vec::new();
        for _ in 0..input.count(8)? {
            colors.push(v::Format::from_raw(input.u32()? as i32));
        }
        let depth = v::Format::from_raw(input.u32()? as i32);
        let stencil = v::Format::from_raw(input.u32()? as i32);
        let mut bindings = Vec::new();
        for _ in 0..input.count(16)? {
            bindings.push(v::VertexInputBindingDescription {
                binding: input.u32()?,
                stride: input.u32()?,
                input_rate: v::VertexInputRate::from_raw(input.u32()? as i32),
            });
        }
        let mut attributes = Vec::new();
        for _ in 0..input.count(32)? {
            attributes.push(v::VertexInputAttributeDescription {
                location: input.u32()?,
                binding: input.u32()?,
                format: v::Format::from_raw(input.u32()? as i32),
                offset: input.u32()?,
            });
        }
        let native_counts = if has_counts {
            let n = input.count(4)?;
            if n as usize != sources.len() {
                return Err(bad_data());
            }
            let mut stages = Vec::new();
            for _ in 0..n {
                let mut counts = Vec::new();
                for _ in 0..input.count(128)? {
                    let slot = i16::try_from(input.u32()?).map_err(|_| bad_data())?;
                    let word = u16::try_from(input.u32()?).map_err(|_| bad_data())?;
                    let sampler_type = u16::try_from(input.u32()?).map_err(|_| bad_data())?;
                    let format = u8::try_from(input.u32()?).map_err(|_| bad_data())?;
                    let separate = input.boolean()?;
                    let count = input.u32()?;
                    if !(0..16).contains(&slot) || count == 0 {
                        return Err(bad_data());
                    }
                    counts.push(super::super::super::bindless::Count {
                        slot,
                        word,
                        sampler_type,
                        format,
                        separate,
                        count,
                    });
                }
                stages.push(counts);
            }
            Some(stages)
        } else {
            None
        };
        if has_rates {
            state.shading_rate.bound = input.boolean()?;
            state.shading_rate.viewport = input.boolean()?;
            for palette in &mut state.shading_rate.palettes {
                *palette = input.u64()?;
            }
        }
        if !input.0.is_empty() {
            return Err(bad_data());
        }
        Ok(Self {
            state,
            primitive,
            sources,
            native_counts,
            origin: None,
            colors,
            depth,
            stencil,
            bindings,
            attributes,
            negative_one_to_one,
        })
    }
}

struct Writer(Vec<u8>);
impl Writer {
    fn u32(&mut self, value: u32) {
        self.0.extend_from_slice(&value.to_le_bytes());
    }
    fn u64(&mut self, value: u64) {
        self.0.extend_from_slice(&value.to_le_bytes());
    }
}
struct Reader<'a>(&'a [u8]);
impl Reader<'_> {
    fn take<const N: usize>(&mut self) -> Result<[u8; N], Error> {
        if self.0.len() < N {
            return Err(bad_data());
        }
        let (value, rest) = self.0.split_at(N);
        self.0 = rest;
        Ok(value.try_into().unwrap())
    }
    fn u32(&mut self) -> Result<u32, Error> {
        Ok(u32::from_le_bytes(self.take()?))
    }
    fn u64(&mut self) -> Result<u64, Error> {
        Ok(u64::from_le_bytes(self.take()?))
    }
    fn boolean(&mut self) -> Result<bool, Error> {
        match self.u32()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(bad_data()),
        }
    }
    fn count(&mut self, max: u32) -> Result<u32, Error> {
        let n = self.u32()?;
        if n > max { Err(bad_data()) } else { Ok(n) }
    }
}
fn bad_data() -> Error {
    Error::Unsupported("invalid graphics pipeline recipe data".into())
}
