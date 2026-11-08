//! Symbol, hash, and dynamic bytes inside a synthetic module image.

use super::linked::{HashKind, Spec};
use super::nso_file::{put_i64, put_u16, put_u32, put_u64};

pub(super) const TEXT: usize = 0x100;
pub(super) const DATA_LEN: u64 = 0x100;

const STRTAB: usize = 0x220;
const SYMTAB: usize = 0x320;
const HASH: usize = 0x500;
const RELA: usize = 0x580;
const JUMP: usize = 0x700;
const RELR: usize = 0x880;
const GNU: usize = 0x980;

const DT_NULL: u64 = 0;
const DT_PLTRELSZ: u64 = 2;
const DT_HASH: u64 = 4;
const DT_STRTAB: u64 = 5;
const DT_SYMTAB: u64 = 6;
const DT_RELA: u64 = 7;
const DT_RELASZ: u64 = 8;
const DT_INIT: u64 = 12;
const DT_JMPREL: u64 = 23;
const DT_INIT_ARRAY: u64 = 25;
const DT_INIT_ARRAYSZ: u64 = 27;
const DT_RELRSZ: u64 = 0x23;
const DT_RELR: u64 = 0x24;
const DT_GNU_HASH: u64 = 0x6fff_fef5;

pub(super) fn fill(image: &mut [u8], spec: &Spec) {
    for (off, word) in &spec.text_words {
        put_u32(image, *off as usize, *word);
    }
    for (off, word) in &spec.data_qwords {
        put_u64(image, *off as usize, *word);
    }
    write_symbols(image, spec);
    write_relocs(image, spec);
    write_dynamic(image, spec);
}

fn write_symbols(image: &mut [u8], spec: &Spec) {
    let mut strtab = vec![0u8];
    let mut name_off = vec![0u32];
    for symbol in &spec.symbols {
        name_off.push(strtab.len() as u32);
        strtab.extend(symbol.name.as_bytes());
        strtab.push(0);
    }
    assert!(
        STRTAB + strtab.len() <= SYMTAB,
        "string table overlaps symbols"
    );
    image[STRTAB..STRTAB + strtab.len()].copy_from_slice(&strtab);
    let nsyms = spec.symbols.len() + 1;
    for index in 1..nsyms {
        let symbol = &spec.symbols[index - 1];
        let at = SYMTAB + index * 24;
        put_u32(image, at, name_off[index]);
        image[at + 4] = if symbol.weak { 0x20 } else { 0x10 };
        put_u16(image, at + 6, if symbol.defined { 1 } else { 0 });
        put_u64(image, at + 8, symbol.value);
    }
    match spec.hash {
        HashKind::Sysv | HashKind::SysvOverGnu => put_u32(image, HASH + 4, nsyms as u32),
        HashKind::Gnu | HashKind::Missing => {}
    }
    if matches!(spec.hash, HashKind::Gnu | HashKind::SysvOverGnu) {
        write_gnu(
            image,
            nsyms as u32,
            matches!(spec.hash, HashKind::SysvOverGnu),
        );
    }
}

fn write_gnu(image: &mut [u8], nsyms: u32, lie: bool) {
    put_u32(image, GNU, 1);
    put_u32(image, GNU + 4, 1);
    put_u32(image, GNU + 8, 1);
    let bucket = if lie { 0 } else { nsyms.saturating_sub(1) };
    put_u32(image, GNU + 24, bucket);
    if !lie && nsyms > 1 {
        let chains = nsyms - 1;
        for index in 0..chains {
            let end = if index + 1 == chains { 1 } else { 0 };
            put_u32(image, GNU + 28 + index as usize * 4, end);
        }
    }
}

fn write_relocs(image: &mut [u8], spec: &Spec) {
    let mut rela = 0usize;
    let mut jump = 0usize;
    for rel in &spec.rels {
        let (base, index) = if rel.jump {
            jump += 1;
            (JUMP, jump - 1)
        } else {
            rela += 1;
            (RELA, rela - 1)
        };
        let at = base + index * 24;
        put_u64(image, at, rel.at);
        put_u64(
            image,
            at + 8,
            (u64::from(rel.sym) << 32) | u64::from(rel.ty),
        );
        put_i64(image, at + 16, rel.add);
    }
    for (index, entry) in spec.relr.iter().enumerate() {
        put_u64(image, RELR + index * 8, *entry);
    }
}

fn write_dynamic(image: &mut [u8], spec: &Spec) {
    let mut tags = vec![
        (DT_SYMTAB, SYMTAB as u64),
        (DT_STRTAB, STRTAB as u64),
        (DT_RELA, RELA as u64),
        (
            DT_RELASZ,
            spec.rels.iter().filter(|rel| !rel.jump).count() as u64 * 24,
        ),
        (DT_JMPREL, JUMP as u64),
        (
            DT_PLTRELSZ,
            spec.rels.iter().filter(|rel| rel.jump).count() as u64 * 24,
        ),
        (DT_RELR, RELR as u64),
        (DT_RELRSZ, spec.relr.len() as u64 * 8),
    ];
    match spec.hash {
        HashKind::Sysv => tags.push((DT_HASH, HASH as u64)),
        HashKind::Gnu => tags.push((DT_GNU_HASH, GNU as u64)),
        HashKind::SysvOverGnu => {
            tags.push((DT_HASH, HASH as u64));
            tags.push((DT_GNU_HASH, GNU as u64));
        }
        HashKind::Missing => {}
    }
    if let Some(init) = spec.init {
        tags.push((DT_INIT, init));
    }
    if let Some(array) = spec.init_array {
        tags.push((DT_INIT_ARRAY, array));
        tags.push((DT_INIT_ARRAYSZ, spec.init_array_size));
    }
    tags.push((DT_NULL, 0));
    assert!(tags.len() <= 14, "dynamic tags overlap the string table");
    for (index, (tag, value)) in tags.iter().enumerate() {
        let at = 0x100 + index * 16;
        put_u64(image, at, *tag);
        put_u64(image, at + 8, *value);
    }
}
