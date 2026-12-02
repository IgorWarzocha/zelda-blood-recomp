//! Asset-declared vertex candidates, never inferred active material bindings.
mod bfres;
pub(super) mod bfsha;
pub mod persistence;
mod read;

use super::{Error, container};
use crate::ScalarType;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

/// One model declaration in one exact FSHA payload. Identical copies retain
/// every supplying archive path without repeating their source arrays.
#[derive(Clone, Debug)]
pub struct VertexDeclaration {
    pub providers: Vec<String>,
    pub shader_archive: String,
    pub shader_model: String,
    pub digest: [u8; 32],
    pub sources: Arc<Vec<[u8; 32]>>,
}

#[derive(Clone, Debug)]
pub struct VertexAttribute {
    pub name: String,
    pub location: u32,
    pub components: u8,
    pub scalar: ScalarType,
}

/// Original Model triangle-list, UINT16 draws using one per-vertex stream.
/// Locations are post-FMAT remap and FSHA-owned; the physical base remains a
/// draw operand. This declaration does not say which locations a VS consumes.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct IndexedFetch {
    pub stride: u32,
    pub attributes: Vec<FetchAttribute>,
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct FetchAttribute {
    pub location: u32,
    pub bfres_format: u32,
    pub offset: u16,
}

#[derive(Clone, Debug)]
pub struct VertexProfile {
    pub asset: String,
    pub shader_archive: String,
    pub shader_model: String,
    /// Original-source digest namespace, not native-direct identity.
    pub sources: Arc<Vec<[u8; 32]>>,
    /// Index into Inventory::declarations; never a selected draw binding.
    pub declaration: Option<usize>,
    pub inputs: Vec<VertexAttribute>,
    pub indexed_fetch: Option<IndexedFetch>,
    /// Unresolved ownership/remapping invalidates this profile, not other assets.
    pub issues: Vec<String>,
    /// Missing/unsupported attributes are not defaults. Reject only if consumed.
    pub slot_issues: Vec<String>,
}

pub struct Inventory {
    pub declarations: Vec<Arc<VertexDeclaration>>,
    pub profiles: Vec<VertexProfile>,
    pub issues: Vec<String>,
    /// Parser contract plus exact selected archive names/contents/dictionaries.
    pub identity: [u8; 32],
}

struct Material {
    asset: String,
    archive: String,
    model: String,
    attributes: BTreeMap<String, RawAttribute>,
    indexed_stride: Option<u32>,
}

#[derive(Clone, Copy)]
struct RawAttribute {
    format: u32,
    offset: u16,
    stream: u8,
}

struct Model {
    providers: Vec<String>,
    archive: String,
    name: String,
    locations: BTreeMap<String, u32>,
    sources: Vec<[u8; 32]>,
    digest: [u8; 32],
}

#[derive(Default)]
pub struct Assets {
    dictionaries: HashMap<u32, Vec<u8>>,
    inputs: BTreeMap<String, [u8; 32]>,
    materials: Vec<Material>,
    models: BTreeMap<(String, String), Vec<Model>>,
    issues: Vec<String>,
}

impl Assets {
    pub fn dictionaries(&mut self, bytes: &[u8]) -> Result<(), Error> {
        let data = container::decode(bytes, &self.dictionaries)?;
        for (_, bytes) in container::sarc(&data)? {
            if bytes.get(..4) == Some(&[0x37, 0xa4, 0x30, 0xec]) {
                self.dictionaries
                    .insert(container::u32(bytes, 4)?, bytes.to_vec());
            }
        }
        self.inputs
            .insert("Pack/ZsDic.pack.zs".into(), crate::sha256::sha256(bytes));
        Ok(())
    }

    /// Feed actual indexed RomFS archives, one at a time. Nested traversal,
    /// dictionaries and source ownership stay here, not in the CPU producer.
    pub fn ingest(&mut self, name: &str, bytes: &[u8]) -> Result<(), Error> {
        self.ingest_with_progress(name, bytes, &mut || Ok(()))
    }

    pub fn ingest_with_progress(
        &mut self,
        name: &str,
        bytes: &[u8],
        pulse: &mut dyn FnMut() -> Result<(), Error>,
    ) -> Result<(), Error> {
        let digest = crate::sha256::sha256(bytes);
        if let Some(old) = self.inputs.get(name) {
            return if old == &digest {
                Ok(())
            } else {
                Err(Error(format!(
                    "asset archive changed during discovery: {name}"
                )))
            };
        }
        self.scan(name, bytes, 0, pulse)?;
        self.inputs.insert(name.into(), digest);
        Ok(())
    }

    fn scan(
        &mut self,
        name: &str,
        bytes: &[u8],
        depth: usize,
        pulse: &mut dyn FnMut() -> Result<(), Error>,
    ) -> Result<(), Error> {
        pulse()?;
        if depth > 16 {
            return Err(Error("asset archive nesting limit".into()));
        }
        let data = container::decode(bytes, &self.dictionaries)?;
        if data.get(..4) == Some(b"SARC") {
            for (member, bytes) in container::sarc(&data)? {
                self.scan(&format!("{name}/{member}"), bytes, depth + 1, pulse)?;
            }
        } else if data.get(..4) == Some(b"FRES") {
            match bfres::parse(name, &data) {
                Ok(materials) => self.materials.extend(materials),
                Err(e) => self.issues.push(format!("{name}: {}", e.0)),
            }
        } else if data.get(..4) == Some(b"FSHA") {
            match bfsha::parse(&data) {
                Ok(models) => {
                    for model in models {
                        let group = self
                            .models
                            .entry((model.archive.clone(), model.name.clone()))
                            .or_default();
                        if !group.iter().any(|old| old.digest == model.digest) {
                            let mut model = model;
                            model.providers.push(name.into());
                            group.push(model);
                        } else if let Some(old) =
                            group.iter_mut().find(|old| old.digest == model.digest)
                        {
                            old.providers.push(name.into());
                        }
                    }
                }
                Err(e) => self.issues.push(format!("{name}: {}", e.0)),
            }
        }
        Ok(())
    }

    pub fn finish(mut self) -> Inventory {
        let mut declarations = Vec::new();
        let mut owners = BTreeMap::new();
        for (key, models) in &mut self.models {
            models.sort_by_key(|model| model.digest);
            let mut entries = Vec::new();
            for model in models {
                model.providers.sort();
                model.providers.dedup();
                let index = declarations.len();
                declarations.push(Arc::new(VertexDeclaration {
                    providers: model.providers.clone(),
                    shader_archive: model.archive.clone(),
                    shader_model: model.name.clone(),
                    digest: model.digest,
                    sources: Arc::new(std::mem::take(&mut model.sources)),
                }));
                entries.push((index, std::mem::take(&mut model.locations)));
            }
            owners.insert(key.clone(), entries);
        }
        let mut profiles = Vec::with_capacity(self.materials.len());
        for material in self.materials {
            let base = VertexProfile {
                asset: material.asset.clone(),
                shader_archive: material.archive.clone(),
                shader_model: material.model.clone(),
                sources: Arc::new(Vec::new()),
                declaration: None,
                inputs: Vec::new(),
                indexed_fetch: None,
                issues: Vec::new(),
                slot_issues: Vec::new(),
            };
            match owners.get(&(material.archive, material.model)) {
                Some(models) => {
                    for (index, locations) in models {
                        let mut profile = base.clone();
                        profile.declaration = Some(*index);
                        profile.sources = Arc::clone(&declarations[*index].sources);
                        let mut fetch = material.indexed_stride.map(|stride| IndexedFetch {
                            stride,
                            attributes: Vec::new(),
                        });
                        for (name, &location) in locations {
                            let attr = material.attributes.get(name);
                            if let (Some(class), Some(attr)) = (&mut fetch, attr) {
                                if attr.stream != 0
                                    || location >= 16
                                    || u32::from(attr.offset) >= class.stride
                                {
                                    fetch = None;
                                } else {
                                    class.attributes.push(FetchAttribute {
                                        location,
                                        bfres_format: attr.format,
                                        offset: attr.offset,
                                    });
                                }
                            }
                            match attr.and_then(|a| attribute_format(a.format)) {
                            Some((components, scalar)) => profile.inputs.push(VertexAttribute {
                                name: name.clone(), location, components, scalar }),
                            None => profile.slot_issues.push(format!("location={location} name={name}: absent or unsupported asset format")),
                        }
                        }
                        profile.inputs.sort_by_key(|input| input.location);
                        profile.indexed_fetch =
                            fetch.filter(|f| !f.attributes.is_empty()).map(|mut f| {
                                f.attributes.sort_unstable();
                                f
                            });
                        profiles.push(profile);
                    }
                }
                None => {
                    let mut profile = base;
                    profile
                        .issues
                        .push("missing ShaderModel archive declaration".into());
                    profiles.push(profile);
                }
            }
        }
        profiles.sort_by(|a, b| a.asset.cmp(&b.asset));
        self.issues.sort();
        let mut identity = super::discovery_identity().as_bytes().to_vec();
        for (name, digest) in self.inputs {
            identity.extend_from_slice(&(name.len() as u64).to_le_bytes());
            identity.extend_from_slice(name.as_bytes());
            identity.extend_from_slice(&digest);
        }
        Inventory {
            declarations,
            profiles,
            issues: self.issues,
            identity: crate::sha256::sha256(&identity),
        }
    }
}

/// Select actual RomFS entries; this is not directory walking or a source scan.
pub fn selected(path: &str) -> bool {
    path.ends_with(".bfres")
        || path.ends_with(".bfres.zs")
        || path.ends_with(".bfsha")
        || path.ends_with(".bfsha.zs")
        || path.ends_with(".pack")
        || path.ends_with(".pack.zs")
        || path.ends_with(".sarc")
        || path.ends_with(".sarc.zs")
        || path.ends_with(".blarc")
        || path.ends_with(".blarc.zs")
}

fn attribute_format(format: u32) -> Option<(u8, ScalarType)> {
    let channel = format >> 8;
    let kind = format & 255;
    let components = match channel {
        2 | 10 | 20 => 1,
        9 | 18 | 23 => 2,
        15 | 24 => 3,
        11 | 12 | 14 | 21 | 25 => 4,
        _ => return None,
    };
    let supported = match channel {
        2 | 9 | 11 => matches!(kind, 1..=4 | 8 | 9),
        10 | 18 | 21 => matches!(kind, 1..=5 | 8 | 9),
        20 | 23 | 24 | 25 => matches!(kind, 3..=5),
        12 => kind == 1,
        14 => matches!(kind, 1..=4 | 8 | 9),
        15 => matches!(kind, 5 | 10),
        _ => false,
    };
    if !supported {
        return None;
    }
    Some((
        components,
        match kind {
            3 => ScalarType::Uint,
            4 => ScalarType::Sint,
            _ => ScalarType::Float,
        },
    ))
}
