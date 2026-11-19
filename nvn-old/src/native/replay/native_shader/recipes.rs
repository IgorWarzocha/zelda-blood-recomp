//! Actual native compute requests live beside their immutable source origins.
//! Persist requests, not compiler output, guest handles, roots or resource data.
use super::*;
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};
mod codec;

const MAGIC: &[u8; 8] = b"NVNCOMP1";
const MAX_BYTES: u64 = 1024 * 1024;

pub(in crate::native::replay) struct Recipe {
    pub identity: [u8; 32],
    pub spec: n::Specialization,
}

impl Recipe {
    pub(in crate::native::replay) fn file(&self) -> Result<PathBuf, Error> {
        let payload = self.payload()?;
        Ok(PathBuf::from("native-direct").join(format!("{:016x}.compute", fingerprint(&payload))))
    }

    pub(in crate::native::replay) fn payload(&self) -> Result<Vec<u8>, Error> {
        codec::encode(self.identity, &self.spec)
    }
}

pub(in crate::native::replay) struct Recipes {
    directory: PathBuf,
    known: HashSet<Vec<u8>>,
    pending: Vec<Recipe>,
}

impl Recipes {
    pub(in crate::native::replay) fn root(&self) -> &Path {
        self.directory.parent().expect("native-direct source root")
    }

    pub(in crate::native::replay) fn open(root: &Path) -> Result<Self, Error> {
        let directory = root.join("native-direct");
        fs::create_dir_all(&directory).map_err(io_error)?;
        let paths = fs::read_dir(&directory)
            .map_err(io_error)?
            .map(|entry| entry.map(|e| e.path()))
            .collect::<Result<Vec<_>, _>>()
            .map_err(io_error)?;
        Self::open_paths(root, paths)
    }

    pub(in crate::native::replay) fn open_selected(
        root: &Path,
        files: &[PathBuf],
    ) -> Result<Self, Error> {
        let mut paths = Vec::new();
        for file in files {
            if file.parent() != Some(Path::new("native-direct"))
                || file.extension().is_none_or(|ext| ext != "compute")
                || file
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .is_none_or(|s| s.len() != 16 || !s.bytes().all(|b| b.is_ascii_hexdigit()))
            {
                return Err(Error::Argument.context("known compute recipe path"));
            }
            paths.push(root.join(file));
        }
        Self::open_paths(root, paths)
    }

    fn open_paths(root: &Path, mut paths: Vec<PathBuf>) -> Result<Self, Error> {
        paths.sort();
        paths.dedup();
        let mut recipes = Self {
            directory: root.join("native-direct"),
            known: HashSet::new(),
            pending: Vec::new(),
        };
        for path in paths {
            if path.extension().is_none_or(|ext| ext != "compute") {
                continue;
            }
            let mut bytes = Vec::new();
            fs::File::open(&path)
                .map_err(io_error)?
                .take(MAX_BYTES + 1)
                .read_to_end(&mut bytes)
                .map_err(io_error)?;
            let recipe = (|| {
                if bytes.len() < 16 || bytes.len() as u64 > MAX_BYTES || &bytes[..8] != MAGIC {
                    return Err(Error::Argument);
                }
                let checksum =
                    u64::from_le_bytes(bytes[8..16].try_into().map_err(|_| Error::Argument)?);
                if checksum != fingerprint(&bytes[16..]) {
                    return Err(Error::Argument);
                }
                codec::decode(&bytes[16..])
            })()
            .map_err(|e| e.context(format!("native compute recipe {}", path.display())))?;
            if recipes.known.insert(bytes[16..].to_vec()) {
                recipes.pending.push(recipe);
            }
        }
        eprintln!(
            "nvn: known native compute recipes={} source=immutable-native-origins; current compiler/capabilities rebuild exact typed requests",
            recipes.pending.len()
        );
        Ok(recipes)
    }

    pub(in crate::native::replay) fn take_pending(&mut self) -> Vec<Recipe> {
        std::mem::take(&mut self.pending)
    }

    pub(in crate::native::replay) fn pending(&self) -> &[Recipe] {
        &self.pending
    }

    pub(in crate::native::replay) fn prepare_sampled_capacities(
        &mut self,
        limit: u32,
    ) -> Result<(), Error> {
        if limit == 0 {
            return Ok(());
        }
        let pending = self.take_pending();
        let previous = pending.len();
        let mut selected = BTreeMap::new();
        for mut recipe in pending {
            if images::sampled_capacities(&mut recipe.spec.images, limit) {
                // Publish the transformed exact input before the existing server
                // manifest names it. Old occupancy recipes remain valid records.
                self.record(recipe.identity, &recipe.spec)?;
            }
            selected.entry(recipe.file()?).or_insert(recipe);
        }
        self.pending = selected.into_values().collect();
        eprintln!(
            "nvn: retained compute descriptor capacities requests={previous} prepared={} sampled_limit={limit}; exact padded ABI, original records retained",
            self.pending.len(),
        );
        Ok(())
    }

    pub(in crate::native::replay) fn record(
        &mut self,
        identity: [u8; 32],
        spec: &n::Specialization,
    ) -> Result<(), Error> {
        let payload = codec::encode(identity, spec)?;
        if self.known.contains(&payload) {
            return Ok(());
        }
        let checksum = fingerprint(&payload);
        let path = self.directory.join(format!("{checksum:016x}.compute"));
        let mut bytes = MAGIC.to_vec();
        bytes.extend_from_slice(&checksum.to_le_bytes());
        bytes.extend_from_slice(&payload);
        if bytes.len() as u64 > MAX_BYTES {
            return Err(Error::Argument.context("native compute recipe size"));
        }
        if path.exists() {
            if fs::read(&path).map_err(io_error)? != bytes {
                return Err(Error::Argument.context("native compute recipe identity collision"));
            }
        } else {
            let temporary = path.with_extension(format!("{}.tmp", std::process::id()));
            let result = (|| -> std::io::Result<()> {
                let mut file = fs::File::create(&temporary)?;
                file.write_all(&bytes)?;
                file.sync_all()?;
                fs::rename(&temporary, &path)?;
                fs::File::open(&self.directory)?.sync_all()
            })();
            if result.is_err() {
                let _ = fs::remove_file(&temporary);
            }
            result.map_err(io_error)?;
        }
        self.known.insert(payload);
        eprintln!(
            "nvn: native compute recipe captured source={identity:02x?} typed_images={} samplers={}; next startup prepares same live pipeline key, no guest payload",
            spec.images.len(),
            spec.samplers.len()
        );
        Ok(())
    }
}

fn fingerprint(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf29ce484222325u64, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3)
    })
}
fn io_error(error: std::io::Error) -> Error {
    Error::Unsupported(format!("native compute recipe I/O: {error}"))
}
