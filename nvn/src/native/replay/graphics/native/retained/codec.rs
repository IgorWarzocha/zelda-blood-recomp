//! Versioned address-free guest fixed state and fetch declarations. No struct dumps.
use super::*;

pub(super) fn encode(r: &Record) -> Vec<u8> {
    let s = &r.state;
    let mut w = Words(Vec::new());
    w.put(r.requests.len() as u32);
    for request in &r.requests {
        for word in request.chunks_exact(4) {
            w.put(u32::from_le_bytes(word.try_into().unwrap()));
        }
    }
    w.put(r.primitive as u32);
    w.put(r.mesh as u32);
    w.put(r.samples);
    w.put(r.negative as u32);
    w.put(s.sample_mask);
    w.put(s.alpha_to_coverage as u32);
    for value in s.blend {
        w.long(value);
    }
    for value in [s.color, s.channel_mask, s.polygon] {
        w.put(value);
    }
    w.long(s.depth);
    for side in s.stencil {
        for value in side {
            w.put(value);
        }
    }
    for value in s.polygon_offset {
        w.put(value.to_bits());
    }
    for value in s.blend_color {
        w.put(value.to_bits());
    }
    for value in [s.depth_clamp, s.discard, s.restart.is_some()] {
        w.put(value as u32);
    }
    w.put(s.line_width.to_bits());
    w.put(s.patch_size);
    w.put(r.formats.len() as u32);
    for value in &r.formats {
        w.put(value.as_raw() as u32);
    }
    w.put(r.depth.as_raw() as u32);
    w.put(r.stencil.as_raw() as u32);
    w.put(r.bindings.len() as u32);
    for b in &r.bindings {
        for value in [b.binding, b.stride, b.input_rate.as_raw() as u32] {
            w.put(value);
        }
    }
    w.put(r.attributes.len() as u32);
    for a in &r.attributes {
        for value in [a.location, a.binding, a.format.as_raw() as u32, a.offset] {
            w.put(value);
        }
    }
    for value in r.shading.primitive_rates {
        w.put(value);
    }
    w.put(r.shading.combiner.as_raw() as u32);
    if r.interface_pending {
        for value in s.attributes {
            w.put(value);
        }
        for stream in s.streams {
            w.put(stream.stride);
            w.put(stream.divisor);
        }
        w.put(s.shading_rate.bound as u32);
        w.put(s.shading_rate.viewport as u32);
        for &palette in s.shading_rate.palette_words() {
            w.long(palette);
        }
    }
    w.0
}

pub(super) fn decode(bytes: &[u8], interface_pending: bool) -> Result<Record, Error> {
    let mut r = Reader(bytes);
    let mut requests = Vec::new();
    for _ in 0..r.count(8)? {
        let mut key = [0; 32];
        for word in key.chunks_exact_mut(4) {
            word.copy_from_slice(&r.word()?.to_le_bytes());
        }
        requests.push(key);
    }
    if requests.is_empty() {
        return Err(Error::Argument);
    }
    let primitive = r.word()? as i32;
    let mesh = r.boolean()?;
    let samples = r.word()?;
    let negative = r.boolean()?;
    let mut state = Snapshot::default();
    state.sample_mask = r.word()?;
    state.alpha_to_coverage = r.boolean()?;
    for value in &mut state.blend {
        *value = r.long()?;
    }
    state.color = r.word()?;
    state.channel_mask = r.word()?;
    state.polygon = r.word()?;
    state.depth = r.long()?;
    for side in &mut state.stencil {
        for value in side {
            *value = r.word()?;
        }
    }
    for value in &mut state.polygon_offset {
        *value = f32::from_bits(r.word()?);
    }
    for value in &mut state.blend_color {
        *value = f32::from_bits(r.word()?);
    }
    state.depth_clamp = r.boolean()?;
    state.discard = r.boolean()?;
    state.restart = r.boolean()?.then_some(0);
    state.line_width = f32::from_bits(r.word()?);
    state.patch_size = r.word()?;
    let formats = (0..r.count(8)?)
        .map(|_| r.word().map(|w| v::Format::from_raw(w as i32)))
        .collect::<Result<Vec<_>, _>>()?;
    let depth = v::Format::from_raw(r.word()? as i32);
    let stencil = v::Format::from_raw(r.word()? as i32);
    let mut bindings = Vec::new();
    for _ in 0..r.count(32)? {
        bindings.push(v::VertexInputBindingDescription {
            binding: r.word()?,
            stride: r.word()?,
            input_rate: v::VertexInputRate::from_raw(r.word()? as i32),
        });
    }
    let mut attributes = Vec::new();
    for _ in 0..r.count(32)? {
        attributes.push(v::VertexInputAttributeDescription {
            location: r.word()?,
            binding: r.word()?,
            format: v::Format::from_raw(r.word()? as i32),
            offset: r.word()?,
        });
    }
    let mut shading = g::ShadingRateState::default();
    for value in &mut shading.primitive_rates {
        *value = r.word()?;
    }
    shading.combiner = v::FragmentShadingRateCombinerOpKHR::from_raw(r.word()? as i32);
    if interface_pending {
        if !bindings.is_empty() || !attributes.is_empty() {
            return Err(Error::Argument.context("pending graphics interface has compiled fields"));
        }
        for value in &mut state.attributes {
            *value = r.word()?;
        }
        for stream in &mut state.streams {
            stream.stride = r.word()?;
            stream.divisor = r.word()?;
        }
        state.shading_rate.bound = r.boolean()?;
        state.shading_rate.viewport = r.boolean()?;
        let mut palettes = [0; 16];
        for palette in &mut palettes {
            *palette = r.long()?;
        }
        state.shading_rate.set_palette_words(palettes);
    }
    if !r.0.is_empty() {
        return Err(Error::Argument);
    }
    Ok(Record {
        interface_pending,
        requests,
        state,
        primitive,
        mesh,
        samples,
        negative,
        formats,
        depth,
        stencil,
        bindings,
        attributes,
        shading,
    })
}

struct Words(Vec<u8>);
impl Words {
    fn put(&mut self, value: u32) {
        self.0.extend_from_slice(&value.to_le_bytes());
    }
    fn long(&mut self, value: u64) {
        self.put(value as u32);
        self.put((value >> 32) as u32);
    }
}
struct Reader<'a>(&'a [u8]);
impl Reader<'_> {
    fn word(&mut self) -> Result<u32, Error> {
        let (word, rest) = self.0.split_at_checked(4).ok_or(Error::Argument)?;
        self.0 = rest;
        Ok(u32::from_le_bytes(
            word.try_into().map_err(|_| Error::Argument)?,
        ))
    }
    fn long(&mut self) -> Result<u64, Error> {
        Ok(u64::from(self.word()?) | (u64::from(self.word()?) << 32))
    }
    fn count(&mut self, limit: u32) -> Result<u32, Error> {
        let n = self.word()?;
        if n > limit {
            return Err(Error::Argument);
        }
        Ok(n)
    }
    fn boolean(&mut self) -> Result<bool, Error> {
        match self.word()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(Error::Argument),
        }
    }
}
