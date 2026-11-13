//! Exact cold compiler inputs, never guest resources or compiled-code aliases.
use super::*;
use crate::native::artifact_codec::Codec;
use std::{fs, io::Read, path::Path};

const MAGIC: &[u8; 8] = b"TKNJOB01";
const MAX_BYTES: u64 = 1024 * 1024;

pub struct ColdRequest {
    source: [u8; 32],
    pub specialization: Specialization,
}

impl ColdRequest {
    /// Complete immutable inputs for the existing exact-request worker.
    pub fn native_files(root: &Path, identity: &[u8; 32]) -> Result<Vec<PathBuf>, String> {
        let request = Self::load(root, identity)?;
        let mut files = Source::native_files(root, &request.source)?;
        files.push(
            PathBuf::from("native-cold-requests")
                .join(format!("{}.request", crate::identity::hex_encode(identity))),
        );
        Ok(files)
    }

    pub(super) fn current_inventory(root: &Path) -> Result<Vec<[u8; 32]>, String> {
        let entries = match fs::read_dir(root.join("native-cold-requests")) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error.to_string()),
        };
        let compiler = compiler_identity().as_bytes();
        let header = 8 + compiler.len();
        let optimize = u8::from(optimizer::enabled().map_err(|e| e.to_string())?);
        let mut keys = Vec::new();
        let mut incompatible = 0;
        for entry in entries {
            let path = entry.map_err(|e| e.to_string())?.path();
            if path.extension().is_none_or(|ext| ext != "request") {
                continue;
            }
            let mut prefix = vec![0; header + 5];
            fs::File::open(&path)
                .and_then(|mut file| file.read_exact(&mut prefix))
                .map_err(|e| format!("read cold request header {}: {e}", path.display()))?;
            if &prefix[..8] != MAGIC {
                return Err(format!("invalid cold request header {}", path.display()));
            }
            if &prefix[8..header] != compiler {
                incompatible += 1;
                continue;
            }
            if prefix[header + 4] > 1 {
                return Err("invalid cold request optimizer flag".into());
            }
            if prefix[header + 4] != optimize {
                incompatible += 1;
                continue;
            }
            let name = path
                .file_stem()
                .and_then(|s| s.to_str())
                .ok_or("cold request name")?;
            if name.len() != 64 || !name.is_ascii() {
                return Err("cold request identity width".into());
            }
            let mut identity = [0; 32];
            for (index, byte) in identity.iter_mut().enumerate() {
                *byte = u8::from_str_radix(&name[index * 2..index * 2 + 2], 16)
                    .map_err(|_| "cold request identity encoding")?;
            }
            keys.push(identity);
        }
        keys.sort();
        keys.dedup();
        if incompatible != 0 {
            eprintln!(
                "native: cold request recovery ignored_incompatible={incompatible}; current compiler/optimizer requests only, old artifacts retained"
            );
        }
        Ok(keys)
    }

    pub fn load(root: &Path, identity: &[u8; 32]) -> Result<Self, String> {
        let path = path(root, identity);
        let file = fs::File::open(&path).map_err(|e| format!("read {}: {e}", path.display()))?;
        let mut bytes = Vec::new();
        file.take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        let compiler = compiler_identity().as_bytes();
        let header = 8 + compiler.len();
        if bytes.len() < header
            || bytes.len() as u64 > MAX_BYTES
            || &bytes[..8] != MAGIC
            || &bytes[8..header] != compiler
            || preparation_digest(&bytes) != *identity
        {
            return Err("cold request compiler/header/checksum mismatch".into());
        }
        let mut input = &bytes[header..];
        if u32::get(&mut input).map_err(str::to_owned)? != ABI_VERSION
            || bool::get(&mut input).map_err(str::to_owned)?
                != optimizer::enabled().map_err(|e| e.to_string())?
        {
            return Err("cold request ABI/optimizer configuration mismatch".into());
        }
        let source = <[u8; 32]>::get(&mut input).map_err(str::to_owned)?;
        let specialization = Specialization::get(&mut input).map_err(str::to_owned)?;
        if !input.is_empty() {
            return Err("cold request trailing bytes".into());
        }
        Ok(Self {
            source,
            specialization,
        })
    }

    pub fn load_source(&self, root: &Path) -> Result<Source, String> {
        Source::load_native(root, &self.source)
    }
}

impl Compiler {
    /// A complete current request survives cancellation before its first result.
    /// Emission and optimization belong to the worker consuming this record.
    pub fn persist_cold_request(
        &mut self,
        source: &Source,
        specialization: &Specialization,
    ) -> Result<(PathBuf, [u8; 32]), CompileFailure> {
        self.remember(source)?;
        let root = self.directory.as_ref().ok_or_else(|| {
            CompileFailure::SourcePersistence("cold compilation requires a source directory".into())
        })?;
        let mut bytes = MAGIC.to_vec();
        bytes.extend_from_slice(compiler_identity().as_bytes());
        ABI_VERSION.put(&mut bytes);
        optimizer::enabled()?.put(&mut bytes);
        source.identity().put(&mut bytes);
        specialization.put(&mut bytes);
        if bytes.len() as u64 > MAX_BYTES {
            return Err(CompileFailure::SourcePersistence(
                "cold request size".into(),
            ));
        }
        let identity = preparation_digest(&bytes);
        let path = path(root, &identity);
        if path.exists() {
            ColdRequest::load(root, &identity).map_err(CompileFailure::SourcePersistence)?;
        } else {
            publish_preparation_record(&path, &bytes).map_err(CompileFailure::SourcePersistence)?;
        }
        Ok((root.clone(), identity))
    }
}

fn path(root: &Path, identity: &[u8; 32]) -> PathBuf {
    root.join("native-cold-requests")
        .join(format!("{}.request", crate::identity::hex_encode(identity)))
}
