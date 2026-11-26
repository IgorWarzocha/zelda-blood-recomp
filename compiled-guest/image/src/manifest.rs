use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Deserialize)]
pub struct Manifest {
    schema: u32,
    pub modules: Vec<Module>,
    pub image: Vec<Word>,
    pub sets: Vec<Set>,
    pub page: u64,
    pub scene: Option<Scene>,
}

#[derive(Deserialize)]
pub struct Module {
    pub name: String,
    pub base: u64,
    pub size: u64,
    text: [u64; 2],
    pub entries: Vec<u64>,
}

#[derive(Deserialize)]
pub struct Word {
    pub pc: u64,
    pub original: u32,
    pub replacement: u32,
}

#[derive(Deserialize)]
pub struct Set {
    pub name: String,
    pub env: String,
    pub default_on: bool,
}

#[derive(Deserialize)]
pub struct Scene {
    pub set: u32,
    pub offset: u32,
}

#[derive(Deserialize)]
pub struct Expected {
    pub exefs_sha256: BTreeMap<String, String>,
}

impl Manifest {
    pub fn validate(&self, expected: &Expected) -> Result<()> {
        if self.schema != 1 || !(1..=16).contains(&self.modules.len()) {
            return Err("invalid execution manifest schema or module count".into());
        }
        if !(1..=32).contains(&expected.exefs_sha256.len()) {
            return Err("invalid ExeFS inventory size".into());
        }
        if expected.exefs_sha256.iter().any(|(name, hash)| {
            matches!(name.as_str(), "" | "." | "..")
                || !name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'.')
                || hash.len() != 64
                || !hash.bytes().all(|b| b.is_ascii_hexdigit())
        }) {
            return Err("invalid ExeFS inventory metadata".into());
        }
        let mut last_end = 0;
        let mut names = BTreeSet::new();
        for module in &self.modules {
            let [start, end] = module.text;
            let image_end = module
                .base
                .checked_add(module.size)
                .ok_or("module address overflow")?;
            if !names.insert(&module.name)
                || !expected.exefs_sha256.contains_key(&module.name)
                || module.base < last_end
                || start < module.base
                || end > image_end
                || start >= end
                || (start | end) & 3 != 0
                || module.entries.is_empty()
                || module
                    .entries
                    .iter()
                    .any(|pc| pc & 3 != 0 || !(start..end).contains(pc))
                || module.entries.windows(2).any(|pair| pair[0] >= pair[1])
            {
                return Err(format!(
                    "invalid declared entries, range or identity: {}",
                    module.name
                )
                .into());
            }
            last_end = image_end;
        }
        let mut words = BTreeSet::new();
        if self.image.len() > 1_000_000
            || self.image.iter().any(|word| {
                word.pc & 3 != 0
                    || !words.insert(word.pc)
                    // Unconditional image changes may patch read-only data,
                    // not just words the lifter consumes.
                    || !self.modules.iter().any(|module| {
                        word.pc >= module.base
                            && word.pc.checked_add(4).is_some_and(|hi| hi <= module.base + module.size)
                    })
            })
        {
            return Err("invalid image patch inventory".into());
        }
        let mut sets = BTreeSet::new();
        if self.sets.len() > 65536
            || self.page & 4095 != 0
            || (!self.sets.is_empty() && self.page == 0)
            || self.sets.iter().any(|set| {
                set.name.is_empty()
                    || set.name.contains('\0')
                    || set.env.contains('\0')
                    || !sets.insert(&set.name)
            })
            || self.scene.as_ref().is_some_and(|scene| {
                scene.set as usize >= self.sets.len()
                    || scene.offset & 3 != 0
                    || scene.offset > 4088
            })
        {
            return Err("invalid runtime patch inventory".into());
        }
        Ok(())
    }
}
