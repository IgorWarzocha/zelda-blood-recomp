use super::image::ImageWord;
use lifter::native::{Continuations, IndirectTargets, Patch, Projection};
use serde::Deserialize;
use std::collections::BTreeMap;

#[derive(Deserialize)]
pub struct Manifest {
    pub schema: u32,
    pub modules: Vec<Module>,
    pub image: Vec<ImageWord>,
    pub spins: Vec<Spin>,
    pub sites: Vec<Site>,
    pub projections: Vec<ProjectionSite>,
    pub sets: Vec<serde_json::Value>,
}

#[derive(Deserialize)]
pub struct Module {
    pub name: String,
    pub base: u64,
    pub size: u64,
    pub text: [u64; 2],
    pub sha256: String,
    pub patched_text_sha256: String,
    pub entries: Vec<u64>,
    #[serde(default)]
    pub procedures: Vec<ProcedureExtent>,
    jump_tables: Vec<JumpTable>,
    local_indirect: Vec<Local>,
    setjmp_calls: Vec<Setjmp>,
    longjmp_branches: Vec<u64>,
}

#[derive(Deserialize)]
pub struct ProcedureExtent {
    pub entry: u64,
    pub end: u64,
}

#[derive(Deserialize)]
struct JumpTable {
    pc: u64,
    targets: Vec<u64>,
}

#[derive(Deserialize)]
struct Local {
    pc: u64,
    lo: u64,
    hi: u64,
}

#[derive(Deserialize)]
struct Setjmp {
    pc: u64,
    target: u64,
}

#[derive(Deserialize)]
pub struct Spin {
    pc: u64,
    head: u64,
}

#[derive(Deserialize)]
pub struct Site {
    pub pc: u64,
    pub set: u32,
    pub original: u32,
    pub replacements: Vec<u32>,
}

#[derive(Deserialize)]
pub struct ProjectionSite {
    pub entry: u64,
    pub pc: u64,
    pub set: u32,
    pub original: u32,
    pub manager_register: u8,
    pub index_register: u8,
    pub view_register: u8,
    pub kind_register: u8,
    pub vector_register: u8,
    pub view_count: u16,
    pub count_offset: u16,
    pub views_offset: u16,
    pub view_stride: u16,
    pub flags_offset: u16,
    pub kind_pointer_offset: u16,
    pub kind_offset: u16,
    pub projection_offset: u16,
}

impl Module {
    pub fn bounds(&self, index: usize) -> (u64, u64) {
        (
            self.entries[index],
            self.entries.get(index + 1).copied().unwrap_or(self.text[1]),
        )
    }

    fn owner(&self, pc: u64) -> Result<(u64, u64), String> {
        if pc & 3 != 0 || pc >= self.text[1] {
            return Err(format!("site {pc:#x} outside executable bounds"));
        }
        let index = self.entries.partition_point(|&start| start <= pc);
        if index == 0 {
            return Err(format!("site {pc:#x} precedes the first executable entry"));
        }
        Ok(self.bounds(index - 1))
    }

    pub fn controls(&self, manifest: &Manifest) -> Result<BTreeMap<u64, Continuations>, String> {
        let end = self
            .base
            .checked_add(self.size)
            .ok_or("module address overflow")?;
        let [lo, hi] = self.text;
        if !matches!(self.name.as_str(), "main" | "sdk" | "subsdk0")
            || !(self.base <= lo && lo < hi && hi <= end && hi & 3 == 0)
            || self.entries.is_empty()
            || self.entries.windows(2).any(|w| w[0] >= w[1])
            || self
                .entries
                .iter()
                .any(|pc| *pc < lo || *pc >= hi || *pc & 3 != 0)
        {
            return Err("invalid module bounds or guest entry inventory".into());
        }
        let mut controls = BTreeMap::<u64, Continuations>::new();
        for table in &self.jump_tables {
            controls
                .entry(self.owner(table.pc)?.0)
                .or_default()
                .insert(table.pc, IndirectTargets::Cases(table.targets.clone()))?;
        }
        for local in &self.local_indirect {
            if self.owner(local.pc)? != (local.lo, local.hi) {
                return Err(format!(
                    "{:#x}: unresolved local range disagrees with owner",
                    local.pc
                ));
            }
            controls
                .entry(local.lo)
                .or_default()
                .insert(local.pc, IndirectTargets::EntireEntry)?;
        }
        for site in &self.setjmp_calls {
            controls
                .entry(self.owner(site.pc)?.0)
                .or_default()
                .setjmp(site.pc, site.target)?;
        }
        for &pc in &self.longjmp_branches {
            controls.entry(self.owner(pc)?.0).or_default().longjmp(pc)?;
        }
        for spin in manifest.spins.iter().filter(|s| (lo..hi).contains(&s.pc)) {
            controls
                .entry(self.owner(spin.pc)?.0)
                .or_default()
                .spin(spin.pc, spin.head)?;
        }
        for site in manifest.sites.iter().filter(|s| (lo..hi).contains(&s.pc)) {
            if site.set as usize >= manifest.sets.len() || site.replacements.is_empty() {
                return Err(format!("{:#x}: invalid instruction alternative", site.pc));
            }
            controls.entry(self.owner(site.pc)?.0).or_default().patch(
                site.pc,
                Patch {
                    switch: site.set,
                    original: site.original,
                    replacements: site.replacements.clone(),
                },
            )?;
        }
        for site in manifest
            .projections
            .iter()
            .filter(|s| (lo..hi).contains(&s.pc))
        {
            if self.owner(site.pc)?.0 != site.entry || site.set as usize >= manifest.sets.len() {
                return Err(format!(
                    "{:#x}: projection entry ownership mismatch",
                    site.pc
                ));
            }
            controls
                .entry(site.entry)
                .or_default()
                .project(Projection {
                    pc: site.pc,
                    switch: site.set,
                    original: site.original,
                    manager: site.manager_register,
                    index: site.index_register,
                    view: site.view_register,
                    kind: site.kind_register,
                    vector: site.vector_register,
                    layout: [
                        site.view_count,
                        site.count_offset,
                        site.views_offset,
                        site.view_stride,
                        site.flags_offset,
                        site.kind_pointer_offset,
                        site.kind_offset,
                        site.projection_offset,
                    ],
                })?;
        }
        Ok(controls)
    }
}
