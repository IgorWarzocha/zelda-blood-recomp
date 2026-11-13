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
