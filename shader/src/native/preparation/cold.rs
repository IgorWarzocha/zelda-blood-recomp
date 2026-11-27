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
        Self::files(root, identity, "native-cold-requests")
    }

    pub fn candidate_native_files(
        root: &Path,
        identity: &[u8; 32],
    ) -> Result<Vec<PathBuf>, String> {
        Self::files(root, identity, "native-candidate-requests")
    }

    fn files(root: &Path, identity: &[u8; 32], directory: &str) -> Result<Vec<PathBuf>, String> {
        let request = Self::load_path(&request_path(root, identity, directory), identity)?;
        let mut files = Source::native_files(root, &request.source)?;
        files.push(
            PathBuf::from(directory)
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
        optimizer::verify().map_err(|e| e.to_string())?;
        let mut keys = Vec::new();
        let mut incompatible = 0;
        let mut unoptimized = 0;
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
            if prefix[header + 4] == 0 {
                unoptimized += 1;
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
        if incompatible != 0 || unoptimized != 0 {
            eprintln!(
                "native: cold request recovery ignored_incompatible={incompatible} rejected_unoptimized={unoptimized}; old artifacts retained"
            );
        }
        Ok(keys)
    }

    pub fn load(root: &Path, identity: &[u8; 32]) -> Result<Self, String> {
        Self::load_path(&path(root, identity), identity)
    }

    /// Asset candidates never enter the inventory of observed live requests.
    pub fn load_candidate(root: &Path, identity: &[u8; 32]) -> Result<Self, String> {
        Self::load_path(
            &request_path(root, identity, "native-candidate-requests"),
            identity,
        )
    }

    fn load_path(path: &Path, identity: &[u8; 32]) -> Result<Self, String> {
        let file = fs::File::open(&path).map_err(|e| format!("read {}: {e}", path.display()))?;
        let mut bytes = Vec::new();
        file.take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        Self::decode(&bytes, identity)
    }

    /// Carry the same checked request codec without creating a queue file.
    pub fn encode(
        source: &Source,
        specialization: &Specialization,
    ) -> Result<Vec<u8>, CompileFailure> {
        let mut bytes = MAGIC.to_vec();
        bytes.extend_from_slice(compiler_identity().as_bytes());
        REQUEST_ABI_VERSION.put(&mut bytes);
        optimizer::verify()?;
        true.put(&mut bytes);
        source.identity().put(&mut bytes);
        specialization.put(&mut bytes);
        if bytes.len() as u64 > MAX_BYTES {
            return Err(CompileFailure::SourcePersistence(
                "cold request size".into(),
            ));
        }
        Ok(bytes)
    }

    pub fn decode(bytes: &[u8], identity: &[u8; 32]) -> Result<Self, String> {
        let compiler = compiler_identity().as_bytes();
        let header = 8 + compiler.len();
        if bytes.len() < header
            || bytes.len() as u64 > MAX_BYTES
            || &bytes[..8] != MAGIC
            || &bytes[8..header] != compiler
            || preparation_digest(bytes) != *identity
        {
            return Err("cold request compiler/header/checksum mismatch".into());
        }
        let mut input = &bytes[header..];
        if u32::get(&mut input).map_err(str::to_owned)? != REQUEST_ABI_VERSION {
            return Err("cold request ABI mismatch".into());
        }
        if !bool::get(&mut input).map_err(str::to_owned)? {
            return Err("unoptimized cold requests are no longer supported".into());
        }
        optimizer::verify().map_err(|e| e.to_string())?;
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

    pub fn matches_source(&self, source: &Source) -> bool {
        self.source == source.identity()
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
        self.persist_request(source, specialization, "native-cold-requests")
    }

    /// Complete speculative inputs use the ordinary checked codec and store,
    /// without promotion into the observed-request recovery inventory.
    pub fn persist_candidate_request(
        &mut self,
        source: &Source,
        specialization: &Specialization,
    ) -> Result<(PathBuf, [u8; 32]), CompileFailure> {
        self.persist_request(source, specialization, "native-candidate-requests")
    }

    fn persist_request(
        &mut self,
        source: &Source,
        specialization: &Specialization,
        directory: &str,
    ) -> Result<(PathBuf, [u8; 32]), CompileFailure> {
        self.remember(source)?;
        let root = self.directory.as_ref().ok_or_else(|| {
            CompileFailure::SourcePersistence("cold compilation requires a source directory".into())
        })?;
        let bytes = ColdRequest::encode(source, specialization)?;
        let identity = preparation_digest(&bytes);
        let path = request_path(root, &identity, directory);
        if path.exists() {
            ColdRequest::load_path(&path, &identity).map_err(CompileFailure::SourcePersistence)?;
        } else {
            publish_preparation_record(&path, &bytes).map_err(CompileFailure::SourcePersistence)?;
        }
        Ok((root.clone(), identity))
    }
}

fn path(root: &Path, identity: &[u8; 32]) -> PathBuf {
    request_path(root, identity, "native-cold-requests")
}

fn request_path(root: &Path, identity: &[u8; 32], directory: &str) -> PathBuf {
    root.join(directory)
        .join(format!("{}.request", crate::identity::hex_encode(identity)))
}
