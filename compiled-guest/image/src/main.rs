//! Compile an admitted guest directory to a relocatable x86-64 ELF data object.

#[path = "../../src/image_abi.rs"]
mod image_abi;
mod manifest;
mod records;

use image_abi::{
    Descriptor, Entry, EntryTable, ImagePatch, RawHash, RawModule, RawSet, RawTableV2,
};
use manifest::{Expected, Manifest};
use records::{Records, Row};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::mem::{align_of, offset_of, size_of};
use std::path::{Path, PathBuf};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn metadata(
    records: &mut Records,
    manifest: &Manifest,
    expected: &Expected,
    tick_hz: u32,
) -> Result<()> {
    let mut module_rows = Vec::new();
    for module in &manifest.modules {
        let mut row = Row::<RawModule>::new();
        row.ptr(offset_of!(RawModule, name), records.string(&module.name));
        row.u64(offset_of!(RawModule, base), module.base);
        row.u64(offset_of!(RawModule, size), module.size);
        row.u64(offset_of!(RawModule, count), module.entries.len() as u64);
        module_rows.push(row);
    }
    let modules = records.table("", module_rows)?;
    let mut hash_rows = Vec::new();
    for (name, hash) in &expected.exefs_sha256 {
        let mut row = Row::<RawHash>::new();
        row.ptr(offset_of!(RawHash, name), records.string(name));
        row.ptr(offset_of!(RawHash, sha256), records.string(hash));
        hash_rows.push(row);
    }
    let hashes = records.table("", hash_rows)?;
    let patches = records.table(
        "",
        manifest.image.iter().map(|word| {
            let mut row = Row::<ImagePatch>::new();
            row.u64(offset_of!(ImagePatch, address), word.pc);
            row.u32(offset_of!(ImagePatch, original), word.original);
            row.u32(offset_of!(ImagePatch, replacement), word.replacement);
            row
        }),
    )?;
    let mut row = Row::<Descriptor>::new();
    row.u32(offset_of!(Descriptor, version), image_abi::VERSION);
    row.u32(
        offset_of!(Descriptor, cpu_size),
        size_of::<cpu::Cpu>() as u32,
    );
    row.u32(
        offset_of!(Descriptor, cpu_align),
        align_of::<cpu::Cpu>() as u32,
    );
    row.u32(
        offset_of!(Descriptor, module_count),
        manifest.modules.len() as u32,
    );
    row.ptr(offset_of!(Descriptor, modules), modules);
    row.u64(
        offset_of!(Descriptor, hash_count),
        expected.exefs_sha256.len() as u64,
    );
    row.ptr(offset_of!(Descriptor, hashes), hashes);
    row.u64(
        offset_of!(Descriptor, patch_count),
        manifest.image.len() as u64,
    );
    row.ptr(offset_of!(Descriptor, patches), patches);
    row.u64(offset_of!(Descriptor, tick_hz), u64::from(tick_hz));
    records.table("cg_image_descriptor", [row])?;
    Ok(())
}

fn patch_table(records: &mut Records, manifest: &Manifest) -> Result<()> {
    let mut set_rows = Vec::new();
    for set in &manifest.sets {
        let mut row = Row::<RawSet>::new();
        row.ptr(offset_of!(RawSet, name), records.string(&set.name));
        row.ptr(offset_of!(RawSet, env), records.string(&set.env));
        row.u32(offset_of!(RawSet, default_on), u32::from(set.default_on));
        set_rows.push(row);
    }
    let sets = records.table("", set_rows)?;
    let (scene_set, scene_offset) = manifest
        .scene
        .as_ref()
        .map_or((u32::MAX, 0), |scene| (scene.set, scene.offset));
    let mut row = Row::<RawTableV2>::new();
    row.u32(offset_of!(RawTableV2, base.version), 2);
    row.u32(
        offset_of!(RawTableV2, base.count),
        manifest.sets.len() as u32,
    );
    row.ptr(offset_of!(RawTableV2, base.sets), sets);
    row.u64(offset_of!(RawTableV2, base.page), manifest.page);
    row.u32(offset_of!(RawTableV2, scene_set), scene_set);
    row.u32(offset_of!(RawTableV2, scene_offset), scene_offset);
    records.table("cg_image_patch_table", [row])?;
    records.patch_flags(manifest.sets.len());
    Ok(())
}

fn directory(records: &mut Records, manifest: &Manifest) -> Result<usize> {
    let entries = manifest
        .modules
        .iter()
        .flat_map(|module| module.entries.iter().copied());
    let pcs = records.table(
        "",
        entries.clone().map(|pc| {
            let mut row = Row::<u64>::new();
            row.u64(0, pc);
            row
        }),
    )?;
    let mut functions = Vec::new();
    for pc in entries {
        let mut row = Row::<Entry>::new();
        row.ptr(0, records.function(format!("f_{pc:x}")));
        functions.push(row);
    }
    let count = functions.len();
    let functions = records.table("", functions)?;
    let mut row = Row::<EntryTable>::new();
    row.u64(offset_of!(EntryTable, count), count as u64);
    row.ptr(offset_of!(EntryTable, pcs), pcs);
    row.ptr(offset_of!(EntryTable, functions), functions);
    records.table("cg_image_entries", [row])?;
    Ok(count)
}

fn compile(manifest: &Path, expected: &Path, exefs: &Path, tick_hz: u32, out: &Path) -> Result<()> {
    let manifest: Manifest = serde_json::from_slice(&fs::read(manifest)?)?;
    let expected: Expected = serde_json::from_slice(&fs::read(expected)?)?;
    manifest.validate(&expected, exefs)?;
    let mut records = Records::new();
    metadata(&mut records, &manifest, &expected, tick_hz)?;
    patch_table(&mut records, &manifest)?;
    let count = directory(&mut records, &manifest)?;
    let object = records.emit()?;
    OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(out)?
        .write_all(&object)?;
    println!(
        "ELF guest metadata: {} verified modules, {count} required entries",
        manifest.modules.len()
    );
    Ok(())
}

fn main() -> Result<()> {
    let args = std::env::args_os()
        .skip(1)
        .map(PathBuf::from)
        .collect::<Vec<_>>();
    let [manifest, expected, exefs, tick, out] = args.as_slice() else {
        return Err("usage: guest-image MANIFEST EXPECTED EXEFS TICK_HZ OUT.o".into());
    };
    let tick_hz: u32 = tick.to_str().ok_or("invalid counter frequency")?.parse()?;
    if tick_hz == 0 {
        return Err("counter frequency must be nonzero".into());
    }
    compile(manifest, expected, exefs, tick_hz, out)
}
