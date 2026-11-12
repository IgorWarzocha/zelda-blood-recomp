//! Address-free compute specialization requests; host capabilities are rebuilt.
use super::*;

pub(super) fn encode(identity: [u8; 32], spec: &n::Specialization) -> Result<Vec<u8>, Error> {
    if !spec.inputs.is_empty()
        || !spec.fragment_outputs.is_empty()
        || spec.geometry_input.is_some()
        || spec.patch_vertices != 0
        || spec.tess_eval.is_some()
    {
        return Err(Error::Argument.context("non-compute facts in native compute recipe"));
    }
    let mut w = Writer(identity.to_vec());
    w.word(spec.images.len() as u32);
    for image in &spec.images {
        for value in [
            image.binding,
            image.count,
            match image.kind {
                n::ImageKind::Sampled => 0,
                n::ImageKind::Storage => 1,
            },
            match image.shape {
                n::ImageShape::D1 => 0,
                n::ImageShape::D2 => 1,
                n::ImageShape::D3 => 2,
                n::ImageShape::Cube => 3,
                n::ImageShape::Buffer => 4,
            },
            match image.component {
                n::Scalar::Float => 0,
                n::Scalar::Sint => 1,
                n::Scalar::Uint => 2,
            },
            image.arrayed as u32,
            image.multisampled as u32,
            image.depth as u32,
            image.format,
            image.access,
            u32::from_le_bytes(image.texel_swizzle),
            image.instructions.len() as u32,
        ] {
            w.word(value);
        }
        for &instruction in &image.instructions {
            w.word(instruction);
        }
    }
    w.word(spec.samplers.len() as u32);
    for sampler in &spec.samplers {
        w.word(sampler.binding);
        w.word(sampler.count);
        w.word(sampler.address_modes.len() as u32);
        for mode in &sampler.address_modes {
            w.word(u32::from_le_bytes([mode[0], mode[1], mode[2], 0]));
        }
    }
    Ok(w.0)
}

pub(super) fn decode(bytes: &[u8]) -> Result<Recipe, Error> {
    let (identity, payload) = bytes.split_at_checked(32).ok_or(Error::Argument)?;
    let mut r = Reader(payload);
    let mut spec = n::Specialization::default();
    for _ in 0..r.count()? {
        let binding = r.word()?;
        let count = r.word()?;
        let kind = match r.word()? {
            0 => n::ImageKind::Sampled,
            1 => n::ImageKind::Storage,
            _ => return Err(Error::Argument),
        };
        let shape = match r.word()? {
            0 => n::ImageShape::D1,
            1 => n::ImageShape::D2,
            2 => n::ImageShape::D3,
            3 => n::ImageShape::Cube,
            4 => n::ImageShape::Buffer,
            _ => return Err(Error::Argument),
        };
        let component = match r.word()? {
            0 => n::Scalar::Float,
            1 => n::Scalar::Sint,
            2 => n::Scalar::Uint,
            _ => return Err(Error::Argument),
        };
        let arrayed = r.boolean()?;
        let multisampled = r.boolean()?;
        let depth = r.boolean()?;
        let format = r.word()?;
        let access = r.word()?;
        let texel_swizzle = r.word()?.to_le_bytes();
        let instructions = (0..r.count()?)
            .map(|_| r.word())
            .collect::<Result<Vec<_>, _>>()?;
        spec.images.push(n::ImageBinding {
            binding,
            count,
            kind,
            shape,
            component,
            arrayed,
            multisampled,
            depth,
            format,
            access,
            instructions,
            texel_swizzle,
        });
    }
    for _ in 0..r.count()? {
        let binding = r.word()?;
        let count = r.word()?;
        let address_modes = (0..r.count()?)
            .map(|_| {
                let [s, t, u, pad] = r.word()?.to_le_bytes();
                if pad != 0 {
                    return Err(Error::Argument);
                }
                Ok([s, t, u])
            })
            .collect::<Result<Vec<_>, _>>()?;
        if address_modes.len() != count as usize {
            return Err(Error::Argument);
        }
        spec.samplers.push(n::SamplerBinding {
            binding,
            count,
            address_modes,
        });
    }
    if !r.0.is_empty() {
        return Err(Error::Argument);
    }
    Ok(Recipe {
        identity: identity.try_into().map_err(|_| Error::Argument)?,
        spec,
    })
}

struct Writer(Vec<u8>);
impl Writer {
    fn word(&mut self, value: u32) {
        self.0.extend_from_slice(&value.to_le_bytes());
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
    fn count(&mut self) -> Result<usize, Error> {
        let count = self.word()? as usize;
        if count > 65536 || count > self.0.len() / 4 {
            return Err(Error::Argument);
        }
        Ok(count)
    }
    fn boolean(&mut self) -> Result<bool, Error> {
        match self.word()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(Error::Argument),
        }
    }
}
