//! Address-free compute specialization requests; host capabilities are rebuilt.
use crate::native as n;
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    time::SystemTime,
};

const MAGIC: &[u8; 8] = b"NVNCOMP4";
const V3_MAGIC: &[u8; 8] = b"NVNCOMP3";
const V2_MAGIC: &[u8; 8] = b"NVNCOMP2";
const LEGACY_MAGIC: &[u8; 8] = b"NVNCOMP1";
const MAX_BYTES: u64 = 1024 * 1024;

pub struct Recipe {
    pub identity: [u8; 32],
    pub spec: n::Specialization,
    /// V1/V2 could group several storage handles under one typed binding.
    pub legacy_storage_array: bool,
    /// Validated bytes in their original schema, preserving observed keys.
    pub payload: Vec<u8>,
}

pub fn inventory(root: &Path) -> Result<Vec<PathBuf>, String> {
    observed_files(&root.join("native-direct"), "compute")
}

/// Preparation prioritises the first use recorded in this profile, not a
/// guessed title phase or a Cartesian product of variants.
pub fn observed_files(dir: &Path, extension: &str) -> Result<Vec<PathBuf>, String> {
    let files = match fs::read_dir(dir) {
        Ok(files) => files,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.to_string()),
    };
    let mut ordered = Vec::new();
    for file in files {
        let file = file.map_err(|error| error.to_string())?;
        let path = file.path();
        if path.extension().is_some_and(|value| value == extension) {
            let created = file
                .metadata()
                .and_then(|stat| stat.modified())
                .unwrap_or(SystemTime::UNIX_EPOCH);
            ordered.push((created, path));
        }
    }
    ordered.sort_unstable();
    Ok(ordered.into_iter().map(|(_, path)| path).collect())
}

pub fn fingerprint(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf29ce484222325u64, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3)
    })
}

/// Read the existing observed-recipe record, not a compiler product.
pub fn load(path: &Path) -> Result<Recipe, String> {
    let mut bytes = Vec::new();
    fs::File::open(path)
        .and_then(|file| file.take(MAX_BYTES + 1).read_to_end(&mut bytes))
        .map_err(|error| format!("{}: {error}", path.display()))?;
    if bytes.len() < 16 || bytes.len() as u64 > MAX_BYTES {
        return Err(format!("invalid native compute request {}", path.display()));
    }
    let schema = if &bytes[..8] == MAGIC {
        4
    } else if &bytes[..8] == V3_MAGIC {
        3
    } else if &bytes[..8] == V2_MAGIC {
        2
    } else if &bytes[..8] == LEGACY_MAGIC {
        1
    } else {
        return Err(format!("invalid native compute request {}", path.display()));
    };
    if u64::from_le_bytes(bytes[8..16].try_into().unwrap()) != fingerprint(&bytes[16..]) {
        return Err(format!("invalid native compute request {}", path.display()));
    }
    decode_schema(&bytes[16..], schema).map_err(|error| format!("{}: {error}", path.display()))
}

pub fn record(root: &Path, identity: [u8; 32], spec: &n::Specialization) -> Result<u64, String> {
    let payload = encode(identity, spec).map_err(str::to_owned)?;
    let checksum = fingerprint(&payload);
    let path = root
        .join("native-direct")
        .join(format!("{checksum:016x}.compute"));
    let mut bytes = MAGIC.to_vec();
    bytes.extend_from_slice(&checksum.to_le_bytes());
    bytes.extend_from_slice(&payload);
    match fs::read(&path) {
        Ok(existing) if existing == bytes => return Ok(checksum),
        Ok(existing)
            if existing.len() == bytes.len()
                && existing[8..] == bytes[8..]
                && matches!(&existing[..8], m if m == V3_MAGIC || m == V2_MAGIC || m == LEGACY_MAGIC) =>
        {
            // Upgrade legacy schema file whose identical payload hashed to the same path.
        }
        Ok(_) => return Err(format!("compute request collision {}", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.to_string()),
    }
    n::publish_preparation_record(&path, &bytes)?;
    Ok(checksum)
}

pub fn encode(identity: [u8; 32], spec: &n::Specialization) -> Result<Vec<u8>, &'static str> {
    if !spec.inputs.is_empty()
        || !spec.fragment_outputs.is_empty()
        || spec.geometry_input.is_some()
        || spec.patch_vertices != 0
        || spec.tess_eval.is_some()
    {
        return Err("non-compute facts in native compute recipe");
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
    w.word(spec.readonly_constant_banks);
    w.word(spec.qualified_constant_banks);
    Ok(w.0)
}

/// Decode the current schema; legacy records are selected by their file header.
pub fn decode(bytes: &[u8]) -> Result<Recipe, &'static str> {
    decode_schema(bytes, 4)
}

fn decode_schema(bytes: &[u8], schema: u8) -> Result<Recipe, &'static str> {
    let (identity, payload) = bytes
        .split_at_checked(32)
        .ok_or("invalid native compute recipe field")?;
    let mut r = Reader(payload);
    let mut spec = n::Specialization::default();
    for _ in 0..r.count()? {
        let binding = r.word()?;
        let count = r.word()?;
        let kind = match r.word()? {
            0 => n::ImageKind::Sampled,
            1 => n::ImageKind::Storage,
            _ => return Err("invalid native compute recipe field"),
        };
        let shape = match r.word()? {
            0 => n::ImageShape::D1,
            1 => n::ImageShape::D2,
            2 => n::ImageShape::D3,
            3 => n::ImageShape::Cube,
            4 => n::ImageShape::Buffer,
            _ => return Err("invalid native compute recipe field"),
        };
        let component = match r.word()? {
            0 => n::Scalar::Float,
            1 => n::Scalar::Sint,
            2 => n::Scalar::Uint,
            _ => return Err("invalid native compute recipe field"),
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
                    return Err("invalid native compute recipe field");
                }
                Ok([s, t, u])
            })
            .collect::<Result<Vec<_>, _>>()?;
        if address_modes.len() != count as usize {
            return Err("invalid native compute recipe field");
        }
        spec.samplers.push(n::SamplerBinding {
            binding,
            count,
            address_modes,
        });
    }
    // NVNCOMP1..3 did not observe the per-bank qualified_constant_banks mask.
    spec.readonly_constant_banks = if schema >= 2 { r.word()? } else { 0 };
    spec.qualified_constant_banks = if schema >= 4 {
        r.word()?
    } else if schema == 3 {
        let _legacy_bool = r.boolean()?;
        0
    } else {
        0
    };
    if !r.0.is_empty() {
        return Err("invalid native compute recipe field");
    }
    let legacy_storage_array = schema <= 2
        && spec.samplers.is_empty()
        && spec
            .images
            .iter()
            .all(|image| image.kind == n::ImageKind::Storage && image.count != 0)
        && spec.images.iter().any(|image| image.count > 1);
    Ok(Recipe {
        identity: identity
            .try_into()
            .map_err(|_| "invalid native compute recipe field")?,
        spec,
        legacy_storage_array,
        payload: bytes.to_vec(),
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
    fn word(&mut self) -> Result<u32, &'static str> {
        let (word, rest) = self
            .0
            .split_at_checked(4)
            .ok_or("invalid native compute recipe field")?;
        self.0 = rest;
        Ok(u32::from_le_bytes(
            word.try_into()
                .map_err(|_| "invalid native compute recipe field")?,
        ))
    }
    fn count(&mut self) -> Result<usize, &'static str> {
        let count = self.word()? as usize;
        if count > 65536 || count > self.0.len() / 4 {
            return Err("invalid native compute recipe field");
        }
        Ok(count)
    }
    fn boolean(&mut self) -> Result<bool, &'static str> {
        match self.word()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err("invalid native compute recipe field"),
        }
    }
}
