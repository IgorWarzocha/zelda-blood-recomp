//! A pass receipt is valid only for the same asset and native store owners.
use super::*;
use serde::{Deserialize, Serialize};
use shader::archive::{discovery_identity, vertex_profiles::persistence};
use std::{fs, io::Read, os::unix::fs::MetadataExt};

const NAME: &str = n::ARCHIVE_STAGE_PASS;
// Original GPL candidates add at most one digest per archive source.
const LIMIT: u64 = 16 * 1024 * 1024;
// Bump when the archive stage/candidate planning or report contract changes.
const VERSION: u32 = 9;

#[derive(Deserialize, Eq, PartialEq, Serialize)]
pub(super) struct Inputs {
    version: u32,
    romfs: [u8; 32],
    discovery: String,
    compiler: String,
    validate: bool,
    target: String,
}

impl Inputs {
    pub fn capture(romfs: &Path, target: CpuPreparationTarget) -> Result<Self, Error> {
        Ok(Self {
            version: VERSION,
            romfs: persistence::PreparedBacking::capture(romfs)
                .map_err(|error| error.0)?
                .identity(),
            discovery: discovery_identity().into(),
            compiler: n::compiler_identity().into(),
            validate: n::uses_external_optimizer(),
            target: format!("{target:?}"),
        })
    }
}

#[derive(Deserialize, Eq, PartialEq, Serialize)]
struct Stamp {
    device: u64,
    inode: u64,
    size: u64,
    born: Option<std::time::SystemTime>,
    mtime: (i64, i64),
    ctime: (i64, i64),
}

impl Stamp {
    fn capture(path: &Path, directory: bool) -> Result<Option<Self>, Error> {
        let meta = match fs::symlink_metadata(path) {
            Ok(meta) if directory && meta.is_dir() || !directory && meta.is_file() => meta,
            Ok(_) => {
                return Err(format!(
                    "unsupported archive preparation store: {}",
                    path.display()
                ));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(format!("stat {}: {error}", path.display())),
        };
        Ok(Some(Self {
            device: meta.dev(),
            inode: meta.ino(),
            // Directory identity invalidates wholesale removal/replacement,
            // not additive product publication. Destructive writers revoke the
            // receipt before mutating a nested key.
            size: if directory { 0 } else { meta.len() },
            born: meta.created().ok(),
            mtime: if directory {
                (0, 0)
            } else {
                (meta.mtime(), meta.mtime_nsec())
            },
            ctime: if directory {
                (0, 0)
            } else {
                (meta.ctime(), meta.ctime_nsec())
            },
        }))
    }

    fn product_database(path: &Path) -> Result<Option<Self>, Error> {
        let Some(mut stamp) = Self::capture(path, false)? else {
            return Ok(None);
        };
        // Appending a product cannot invalidate the pass. Supported repairs
        // and retirement revoke it before publication; owner replacement does.
        stamp.size = 0;
        stamp.mtime = (0, 0);
        stamp.ctime = (0, 0);
        Ok(Some(stamp))
    }
}

/// Supported producers atomically add immutable keys. Their replacement/repair
/// and prune routes revoke the receipt before writing; wholesale directory
/// removal changes its identity. The normal artifact consumer still checks
/// selected bytes. Arbitrary edits inside a cache are not an owner protocol.
#[derive(Deserialize, Eq, PartialEq, Serialize)]
pub(super) struct Store {
    originals: Option<Stamp>,
    products: Option<Stamp>,
    artifacts: Option<Stamp>,
    eligibility: Option<Stamp>,
    inventory: Option<Stamp>,
    plan_pointer: Option<Stamp>,
    plans: Option<Stamp>,
}

impl Store {
    pub fn capture(root: &Path) -> Result<Self, Error> {
        Ok(Self {
            originals: Stamp::capture(&root.join(shader::archive::ORIGINAL_STORE), false)?,
            products: Stamp::product_database(&n::native_products_path(root))?,
            artifacts: Stamp::capture(&root.join("native-artifacts"), true)?,
            eligibility: Stamp::capture(&root.join("native-eligibility"), true)?,
            inventory: Stamp::capture(&root.join("native-programs.inventory"), false)?,
            plan_pointer: Stamp::capture(&root.join(persistence::POINTER), false)?,
            plans: Stamp::capture(&root.join("asset-plans"), true)?,
        })
    }

    fn has_discovery(&self) -> bool {
        self.originals.is_some()
            && self.inventory.is_some()
            && self.plan_pointer.is_some()
            && self.plans.is_some()
    }
}

#[derive(Deserialize, Serialize)]
pub(super) struct Receipt {
    pub inputs: Inputs,
    pub store: Store,
    pub report: ArchiveStageReport,
}

impl Receipt {
    pub fn read(root: &Path) -> Result<Option<Self>, Error> {
        let file = match fs::File::open(root.join(NAME)) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.to_string()),
        };
        let mut bytes = Vec::new();
        file.take(LIMIT + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| error.to_string())?;
        if bytes.len() as u64 > LIMIT || bytes.len() < 32 {
            return Err("receipt extent".into());
        }
        let end = bytes.len() - 32;
        if n::preparation_digest(&bytes[..end]) != bytes[end..] {
            return Err("receipt checksum".into());
        }
        let mut receipt: Self =
            serde_json::from_slice(&bytes[..end]).map_err(|error| error.to_string())?;
        if receipt.inputs.version != VERSION || !receipt.report.is_accounted() {
            return Err("receipt format or work accounting".into());
        }
        receipt.report.reused = true;
        Ok(Some(receipt))
    }

    pub fn write(self, root: &Path) -> Result<ArchiveStageReport, Error> {
        let report = &self.report;
        if !report.is_accounted()
            || !self.store.has_discovery()
            || (report.products != 0 || report.candidate_products != 0)
                && self.store.products.is_none()
                && self.store.artifacts.is_none()
        {
            return Err("archive stage pass did not publish its full work accounting".into());
        }
        let mut bytes = serde_json::to_vec(&self).map_err(|error| error.to_string())?;
        bytes.extend_from_slice(&n::preparation_digest(&bytes));
        if bytes.len() as u64 > LIMIT {
            return Err("archive stage pass receipt too large".into());
        }
        n::publish_preparation_record(&root.join(NAME), &bytes)?;
        Ok(self.report)
    }
}
