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
        ABI_VERSION.put(&mut bytes);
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
        if u32::get(&mut input).map_err(str::to_owned)? != ABI_VERSION {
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
