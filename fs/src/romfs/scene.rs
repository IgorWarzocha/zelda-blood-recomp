//! Only the string-valued Banc metadata needed for advisory host read-ahead.
//! This is not a general BYML loader; guest resource interpretation stays guest-owned.

pub(super) struct Scene {
    pub name: String,
    pub prefixes: Vec<String>,
    pub terrain: Option<String>,
}

impl Scene {
    pub fn parse(path: &str, bytes: &[u8]) -> Option<Self> {
        let name = path
            .strip_prefix("Banc/GameBancParam/")?
            .split('.')
            .next()?;
        if !component(name) {
            return None;
        }
        let byml = Strings::new(bytes)?;
        let root = byml.word(12)?;
        let mut prefixes = vec![
            format!("Tex/RBake_Scene_{name}_"),
            format!("Bake/Scene/{name}_"),
            format!("PreComputedCulling/{name}/"),
        ];
        let terrain = byml
            .string(root, "TerrainSceneName")
            .filter(|v| component(v));
        if let Some(terrain) = &terrain {
            prefixes.push(format!("TerrainArc/{terrain}/"));
        }
        // The authored Work path identifies the actual Banc directory. Do not
        // derive it by stripping age suffixes from arbitrary scene names.
        if let Some(main) = byml
            .child(root, "Banc")
            .and_then(|a| byml.string(a, "Main"))
        {
            if let Some(main) = main.strip_prefix("Work/Banc/Scene/") {
                if let Some((dir, file)) = main.rsplit_once('/') {
                    if super::relative_ok(dir) {
                        let stem = file.split('.').next()?;
                        if component(stem) {
                            prefixes.push(format!("Banc/{dir}/{stem}_"));
                            if let Some(foliage) = byml.string(root, "FoliageScene") {
                                let foliage = foliage.rsplit('/').next()?.split('.').next()?;
                                if component(foliage) {
                                    prefixes
                                        .push(format!("Foliage/Placement/Scene/{dir}/{foliage}."));
                                }
                            }
                        }
                    }
                }
            }
        }
        Some(Self {
            name: name.to_owned(),
            prefixes,
            terrain,
        })
    }

    pub fn accepts(&self, path: &str) -> bool {
        // Terrain channels share a TSCB but have explicit child/adult variants.
        !(self.name.ends_with("_Child") && path.contains(".adult.")
            || self.name.ends_with("_Adult") && path.contains(".child."))
    }
}

fn component(value: &str) -> bool {
    !value.is_empty()
        && value.len() < 256
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

struct Strings<'a> {
    bytes: &'a [u8],
    keys: usize,
    values: usize,
}

impl<'a> Strings<'a> {
    fn new(bytes: &'a [u8]) -> Option<Self> {
        if bytes.get(..2)? != b"YB"
            || !(2..=7).contains(&u16::from_le_bytes(bytes.get(2..4)?.try_into().ok()?))
        {
            return None;
        }
        let mut this = Self {
            bytes,
            keys: 0,
            values: 0,
        };
        this.keys = this.word(4)?;
        this.values = this.word(8)?;
        Some(this)
    }

    fn word(&self, at: usize) -> Option<usize> {
        Some(u32::from_le_bytes(self.bytes.get(at..at.checked_add(4)?)?.try_into().ok()?) as usize)
    }

    fn count(&self, at: usize, tag: u8) -> Option<usize> {
        let header = self.word(at)?;
        ((header & 255) == usize::from(tag)).then_some(header >> 8)
    }

    fn text(&self, table: usize, index: usize) -> Option<&'a str> {
        if index >= self.count(table, 0xc2)? {
            return None;
        }
        let offset = self.word(table.checked_add(4)?.checked_add(index.checked_mul(4)?)?)?;
        let tail = self.bytes.get(table.checked_add(offset)?..)?;
        let end = tail.iter().position(|b| *b == 0)?;
        std::str::from_utf8(&tail[..end]).ok()
    }

    fn field(&self, node: usize, key: &str) -> Option<(u8, usize)> {
        let count = self.count(node, 0xc1)?;
        // The complete 64 KiB metadata buffer bounds both work and offsets.
        if count > self.bytes.len() / 8 {
            return None;
        }
        for i in 0..count {
            let at = node.checked_add(4)?.checked_add(i.checked_mul(8)?)?;
            let header = self.word(at)?;
            if self.text(self.keys, header & 0x00ff_ffff)? == key {
                return Some(((header >> 24) as u8, self.word(at.checked_add(4)?)?));
            }
        }
        None
    }

    fn string(&self, node: usize, key: &str) -> Option<String> {
        let (tag, index) = self.field(node, key)?;
        if tag != 0xa0 {
            return None;
        }
        Some(self.text(self.values, index)?.to_owned())
    }

    fn child(&self, node: usize, key: &str) -> Option<usize> {
        let (tag, at) = self.field(node, key)?;
        (tag == 0xc1).then_some(at)
    }
}
