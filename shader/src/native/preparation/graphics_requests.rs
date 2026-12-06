//! Observed address-free graphics requests, independent of compiled products.
use super::*;
use crate::native::artifact_codec::Codec;
use std::{fs, io::Read, path::Path, sync::OnceLock};

const MAGIC: &[u8; 8] = b"TKNGFX11";
const SCHEMA10_MAGIC: &[u8; 8] = b"TKNGFX10";
const SCHEMA9_MAGIC: &[u8; 8] = b"TKNGFX09";
const SCHEMA8_MAGIC: &[u8; 8] = b"TKNGFX08";
const SCHEMA7_MAGIC: &[u8; 8] = b"TKNGFX07";
const SCHEMA6_MAGIC: &[u8; 8] = b"TKNGFX06";
const SCHEMA5_MAGIC: &[u8; 8] = b"TKNGFX05";
const SCHEMA4_MAGIC: &[u8; 8] = b"TKNGFX04";
const SCHEMA3_MAGIC: &[u8; 8] = b"TKNGFX03";
const SCHEMA2_MAGIC: &[u8; 8] = b"TKNGFX02";
const LEGACY_MAGIC: &[u8; 8] = b"TKNGFX01";
const MAX_BYTES: u64 = 1024 * 1024;

pub struct GraphicsRequest {
    pub identity: [u8; 32],
    source: [u8; 32],
    pub specialization: Specialization,
}

/// A layout-only variant is not independent shader demand. Lend its exact
/// address-free declaration to the first real driver recipe that needs it.
pub struct GraphicsDeclaration {
    identity: [u8; 32],
    bytes: Vec<u8>,
    published: OnceLock<Result<[u8; 32], String>>,
}

impl GraphicsDeclaration {
    pub fn new(source: [u8; 32], specialization: &Specialization) -> Self {
        let mut bytes = MAGIC.to_vec();
        ABI_VERSION.put(&mut bytes);
        source.put(&mut bytes);
        specialization.put(&mut bytes);
        let identity = crate::sha256::sha256(&bytes);
        Self {
            identity,
            bytes,
            published: OnceLock::new(),
        }
    }

    pub fn publish(&self, root: &Path) -> Result<[u8; 32], String> {
        self.published
            .get_or_init(|| {
                if self.bytes.len() as u64 > MAX_BYTES {
                    return Err("graphics request size".into());
                }
                let file = path(root, &self.identity);
                if file.try_exists().map_err(|error| error.to_string())? {
                    GraphicsRequest::load(root, self.identity)?;
                } else {
                    crate::ampere::provenance::atomic(&file, &self.bytes)?;
                }
                Ok(self.identity)
            })
            .clone()
    }
}

impl GraphicsRequest {
    /// Complete native source identity from this checksum-validated request.
    pub fn source_identity(&self) -> [u8; 32] {
        self.source
    }

    pub fn load_source(&self, root: &Path) -> Result<Source, String> {
        Source::load_native(root, &self.source)
    }

    pub fn for_device(
        &self,
        subgroup_size: u32,
        dynamic_texture_offsets: bool,
        cooperative_matrix: bool,
        preserved_float16: bool,
        shader_fma: FmaFeatures,
        denorm_flush_32: bool,
    ) -> Specialization {
        let mut spec = self.specialization.clone();
        spec.subgroup_size = subgroup_size;
        spec.dynamic_texture_offsets = dynamic_texture_offsets;
        spec.cooperative_matrix = cooperative_matrix;
        spec.vulkan_memory_model = false;
        spec.preserved_float16 = preserved_float16;
        spec.shader_fma = shader_fma;
        spec.denorm_flush_32 = denorm_flush_32;
        // The current renderer selects its actual heap route separately.
        // Retained occupancy remains available to a descriptor-set fallback.
        spec.runtime_sampled_images = false;
        spec.fault_capture = false;
        spec.fault_reporting = false;
        spec
    }

    pub fn load(root: &Path, identity: [u8; 32]) -> Result<Self, String> {
        let path = path(root, &identity);
        let file = fs::File::open(&path).map_err(|e| format!("read {}: {e}", path.display()))?;
        let mut bytes = Vec::new();
        file.take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        if bytes.len() < 44
            || bytes.len() as u64 > MAX_BYTES
            || (&bytes[..8] != MAGIC
                && &bytes[..8] != SCHEMA10_MAGIC
                && &bytes[..8] != SCHEMA9_MAGIC
                && &bytes[..8] != SCHEMA8_MAGIC
                && &bytes[..8] != SCHEMA7_MAGIC
                && &bytes[..8] != SCHEMA6_MAGIC
                && &bytes[..8] != SCHEMA5_MAGIC
                && &bytes[..8] != SCHEMA4_MAGIC
                && &bytes[..8] != SCHEMA3_MAGIC
                && &bytes[..8] != SCHEMA2_MAGIC
                && &bytes[..8] != LEGACY_MAGIC)
            || crate::sha256::sha256(&bytes) != identity
        {
            return Err(format!(
                "graphics request header/checksum: {}",
                path.display()
            ));
        }
        let mut input = &bytes[8..];
        if u32::get(&mut input).map_err(str::to_owned)? != ABI_VERSION {
            return Err("graphics request ABI mismatch".into());
        }
        let source = <[u8; 32]>::get(&mut input).map_err(str::to_owned)?;
        let specialization = if &bytes[..8] == MAGIC {
            Specialization::get(&mut input).map_err(str::to_owned)?
        } else {
            let schema = if &bytes[..8] == SCHEMA10_MAGIC {
                10
            } else if &bytes[..8] == SCHEMA9_MAGIC {
                9
            } else if &bytes[..8] == SCHEMA8_MAGIC {
                8
            } else if &bytes[..8] == SCHEMA7_MAGIC {
                7
            } else if &bytes[..8] == SCHEMA6_MAGIC {
                6
            } else if &bytes[..8] == SCHEMA5_MAGIC {
                5
            } else if &bytes[..8] == SCHEMA4_MAGIC {
                4
            } else if &bytes[..8] == SCHEMA3_MAGIC {
                3
            } else if &bytes[..8] == SCHEMA2_MAGIC {
                2
            } else {
                1 // The authenticated header is TKNGFX01.
            };
            crate::native::artifact_codec::graphics_specialization_legacy(&mut input, schema)
                .map_err(str::to_owned)?
        };
        if !input.is_empty() || specialization.fault_capture || specialization.fault_reporting {
            return Err("graphics request trailing bytes or diagnostic capture".into());
        }
        Ok(Self {
            identity,
            source,
            specialization,
        })
    }
}

impl Compiler {
    pub(super) fn remember_graphics_request(
        &mut self,
        source: &Source,
        specialization: &Specialization,
    ) -> Result<Option<[u8; 32]>, CompileFailure> {
        let Some(root) = self.directory.as_ref() else {
            return Ok(None);
        };
        if specialization.fault_capture || specialization.fault_reporting {
            return Ok(None);
        }
        let declaration = GraphicsDeclaration::new(source.identity(), specialization);
        let identity = declaration.identity;
        if self.graphics_requests.contains(&identity) {
            return Ok(Some(identity));
        }
        declaration
            .publish(root)
            .map_err(CompileFailure::SourcePersistence)?;
        self.graphics_requests.insert(identity);
        if self.graphics_requests.len().is_power_of_two() {
            eprintln!(
                "native: observed graphics requests retained={} full_specialization=true runtime_resources=false",
                self.graphics_requests.len()
            );
        }
        Ok(Some(identity))
    }
}

fn path(root: &Path, identity: &[u8; 32]) -> PathBuf {
    root.join("native-graphics-requests")
        .join(format!("{}.request", crate::identity::hex_encode(identity)))
}
