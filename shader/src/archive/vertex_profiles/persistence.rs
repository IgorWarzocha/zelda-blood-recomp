//! Checked desktop discovery products. These are not compiler or device receipts.
use super::{Error, Inventory, VertexAttribute, VertexDeclaration, VertexProfile};
use crate::{ScalarType, ampere::provenance::atomic, sha256::sha256};
use std::{
    collections::{HashMap, hash_map::Entry},
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::Arc,
};

const MAGIC: &[u8; 8] = b"TKADP001";
const MAX_BYTES: u64 = 1024 * 1024 * 1024;
pub const POINTER: &str = "asset-discovery-plan.tsv";

/// Publish the immutable plan first, then its small atomic discovery pointer.
pub fn write_plan(root: &Path, inventory: &Inventory) -> Result<PathBuf, Error> {
    let payload = encode(inventory)?;
    let payload_sha = sha256(&payload);
    let inventory_sha = source_digest(root)?;
    let mut bytes = MAGIC.to_vec();
    string(&mut bytes, super::super::discovery_identity())?;
    bytes.extend_from_slice(&inventory_sha);
    bytes.extend_from_slice(&payload_sha);
    bytes.extend_from_slice(&payload);
    if bytes.len() as u64 > MAX_BYTES {
        return Err(failure("plan exceeds ingestion limit"));
    }
    let plan_sha = sha256(&bytes);
    let relative = format!("asset-plans/{}.plan", hex(&plan_sha));
    let path = root.join(&relative);
    atomic(&path, &bytes).map_err(Error)?;
    let pointer = format!(
        "version\t1\nparser\t{}\nplan_sha256\t{}\npayload_sha256\t{}\ninventory_sha256\t{}\nassets_identity\t{}\nplan\t{relative}\n",
        super::super::discovery_identity(),
        hex(&plan_sha),
        hex(&payload_sha),
        hex(&inventory_sha),
        hex(&inventory.identity),
    );
    atomic(&root.join(POINTER), pointer.as_bytes()).map_err(Error)?;
    Ok(path)
}

/// The expected digest must come from the selected desktop input manifest, not
/// from this file. Exact bytes/current parser do not waive original-source loads.
pub fn load_plan(root: &Path, path: &Path, expected_sha: [u8; 32]) -> Result<Inventory, Error> {
    let file =
        fs::File::open(path).map_err(|e| failure(format!("open {}: {e}", path.display())))?;
    if file.metadata().map_err(|e| failure(e.to_string()))?.len() > MAX_BYTES {
        return Err(failure("plan exceeds ingestion limit"));
    }
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| failure(e.to_string()))?;
    if bytes.len() as u64 > MAX_BYTES || sha256(&bytes) != expected_sha {
        return Err(failure("plan size/digest mismatch"));
    }
    let mut reader = Reader(&bytes);
    if reader.take(8)? != MAGIC || reader.string()? != super::super::discovery_identity() {
        return Err(failure("plan schema/parser contract mismatch"));
    }
    if reader.digest()? != source_digest(root)? {
        return Err(failure("plan source inventory mismatch"));
    }
    let payload_sha = reader.digest()?;
    if sha256(reader.0) != payload_sha {
        return Err(failure("plan payload checksum mismatch"));
    }
    decode(reader)
}

fn source_digest(root: &Path) -> Result<[u8; 32], Error> {
    let bytes = fs::read(root.join("native-programs.inventory"))
        .map_err(|e| failure(format!("source inventory: {e}")))?;
    Ok(sha256(&bytes))
}

fn encode(inventory: &Inventory) -> Result<Vec<u8>, Error> {
    // Shared FSHA source sets can otherwise be repeated once per material.
    // Intern by existing Arc ownership, not by repeatedly comparing a model's
    // entire source array for every material. IDs follow inventory order.
    let mut ids = HashMap::new();
    let mut sets = Vec::new();
    for sources in inventory
        .declarations
        .iter()
        .map(|d| &d.sources)
        .chain(inventory.profiles.iter().map(|p| &p.sources))
    {
        if let Entry::Vacant(entry) = ids.entry(source_key(sources)) {
            let id = u32::try_from(sets.len()).map_err(|_| failure("too many source sets"))?;
            entry.insert(id);
            sets.push(sources.as_slice());
        }
    }
    let mut out = inventory.identity.to_vec();
    count(&mut out, sets.len())?;
    for sources in sets {
        count(&mut out, sources.len())?;
        for source in sources {
            out.extend_from_slice(source);
        }
    }
    count(&mut out, inventory.declarations.len())?;
    for declaration in &inventory.declarations {
        strings(&mut out, &declaration.providers)?;
        string(&mut out, &declaration.shader_archive)?;
        string(&mut out, &declaration.shader_model)?;
        out.extend_from_slice(&declaration.digest);
        word(&mut out, ids[&source_key(&declaration.sources)]);
    }
    count(&mut out, inventory.profiles.len())?;
    for profile in &inventory.profiles {
        string(&mut out, &profile.asset)?;
        string(&mut out, &profile.shader_archive)?;
        string(&mut out, &profile.shader_model)?;
        let declaration = match profile.declaration {
            Some(index) if index < inventory.declarations.len() => {
                u32::try_from(index).map_err(|_| failure("declaration index overflow"))?
            }
            Some(_) => return Err(failure("invalid declaration index")),
            None => u32::MAX,
        };
        word(&mut out, declaration);
        word(&mut out, ids[&source_key(&profile.sources)]);
        count(&mut out, profile.inputs.len())?;
        for input in &profile.inputs {
            string(&mut out, &input.name)?;
            word(&mut out, input.location);
            out.extend_from_slice(&[input.components, input.scalar as u8]);
        }
        strings(&mut out, &profile.issues)?;
        strings(&mut out, &profile.slot_issues)?;
    }
    strings(&mut out, &inventory.issues)?;
    Ok(out)
}

fn decode(mut reader: Reader<'_>) -> Result<Inventory, Error> {
    let identity = reader.digest()?;
    let mut sets = Vec::new();
    for _ in 0..reader.count(4)? {
        let mut sources = Vec::new();
        for _ in 0..reader.count(32)? {
            sources.push(reader.digest()?);
        }
        sets.push(Arc::new(sources));
    }
    let mut declarations = Vec::new();
    for _ in 0..reader.count(48)? {
        declarations.push(Arc::new(VertexDeclaration {
            providers: reader.strings()?,
            shader_archive: reader.string()?,
            shader_model: reader.string()?,
            digest: reader.digest()?,
            sources: source_set(&sets, reader.word()?)?,
        }));
    }
    let mut profiles = Vec::new();
    for _ in 0..reader.count(32)? {
        let asset = reader.string()?;
        let shader_archive = reader.string()?;
        let shader_model = reader.string()?;
        let index = reader.word()?;
        let declaration = if index == u32::MAX {
            None
        } else {
            if index as usize >= declarations.len() {
                return Err(failure("invalid declaration index"));
            }
            Some(index as usize)
        };
        let sources = source_set(&sets, reader.word()?)?;
        if declaration.is_some_and(|index| {
            !Arc::ptr_eq(&declarations[index].sources, &sources)
                && declarations[index].sources != sources
        }) {
            return Err(failure("profile/declaration source mismatch"));
        }
        let mut inputs = Vec::new();
        for _ in 0..reader.count(10)? {
            let name = reader.string()?;
            let location = reader.word()?;
            let pair = reader.take(2)?;
            if !(1..=4).contains(&pair[0]) {
                return Err(failure("invalid input component count"));
            }
            let scalar = match pair[1] {
                0 => ScalarType::Float,
                1 => ScalarType::Sint,
                2 => ScalarType::Uint,
                _ => return Err(failure("invalid input scalar")),
            };
            inputs.push(VertexAttribute {
                name,
                location,
                components: pair[0],
                scalar,
            });
        }
        profiles.push(VertexProfile {
            asset,
            shader_archive,
            shader_model,
            declaration,
            sources,
            inputs,
            issues: reader.strings()?,
            slot_issues: reader.strings()?,
        });
    }
    let issues = reader.strings()?;
    if !reader.0.is_empty() {
        return Err(failure("trailing plan payload"));
    }
    Ok(Inventory {
        profiles,
        issues,
        identity,
        declarations,
    })
}

fn source_set(sets: &[Arc<Vec<[u8; 32]>>], index: u32) -> Result<Arc<Vec<[u8; 32]>>, Error> {
    sets.get(index as usize)
        .cloned()
        .ok_or_else(|| failure("invalid source set index"))
}

fn source_key(sources: &Arc<Vec<[u8; 32]>>) -> *const Vec<[u8; 32]> {
    if sources.is_empty() {
        std::ptr::null()
    } else {
        Arc::as_ptr(sources)
    }
}

struct Reader<'a>(&'a [u8]);
impl<'a> Reader<'a> {
    fn take(&mut self, length: usize) -> Result<&'a [u8], Error> {
        let value = self
            .0
            .get(..length)
            .ok_or_else(|| failure("truncated plan"))?;
        self.0 = &self.0[length..];
        Ok(value)
    }
    fn word(&mut self) -> Result<u32, Error> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn count(&mut self, minimum_width: usize) -> Result<usize, Error> {
        let count = self.word()? as usize;
        if count > self.0.len() / minimum_width {
            return Err(failure("invalid plan count"));
        }
        Ok(count)
    }
    fn digest(&mut self) -> Result<[u8; 32], Error> {
        Ok(self.take(32)?.try_into().unwrap())
    }
    fn string(&mut self) -> Result<String, Error> {
        let length = self.count(1)?;
        String::from_utf8(self.take(length)?.to_vec()).map_err(|_| failure("plan string encoding"))
    }
    fn strings(&mut self) -> Result<Vec<String>, Error> {
        let mut strings = Vec::new();
        for _ in 0..self.count(4)? {
            strings.push(self.string()?);
        }
        Ok(strings)
    }
}

fn word(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}
fn count(out: &mut Vec<u8>, value: usize) -> Result<(), Error> {
    word(
        out,
        u32::try_from(value).map_err(|_| failure("plan field overflow"))?,
    );
    Ok(())
}
fn string(out: &mut Vec<u8>, value: &str) -> Result<(), Error> {
    count(out, value.len())?;
    out.extend_from_slice(value.as_bytes());
    Ok(())
}
fn strings(out: &mut Vec<u8>, values: &[String]) -> Result<(), Error> {
    count(out, values.len())?;
    for value in values {
        string(out, value)?;
    }
    Ok(())
}
fn hex(bytes: &[u8; 32]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
fn failure(detail: impl std::fmt::Display) -> Error {
    Error(format!("asset discovery plan: {detail}"))
}
