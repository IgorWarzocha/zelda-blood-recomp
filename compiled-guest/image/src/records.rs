use object::write::{
    Object, Relocation, SectionId, StandardSection, Symbol, SymbolId, SymbolSection,
};
use object::{
    Architecture, BinaryFormat, Endianness, RelocationEncoding, RelocationFlags, RelocationKind,
    SectionKind, SymbolFlags, SymbolKind, SymbolScope,
};
use std::mem::size_of;

pub struct Row<T> {
    bytes: Vec<u8>,
    relocations: Vec<(usize, SymbolId)>,
    layout: std::marker::PhantomData<T>,
}

impl<T> Row<T> {
    pub fn new() -> Self {
        Self {
            bytes: vec![0; size_of::<T>()],
            relocations: Vec::new(),
            layout: std::marker::PhantomData,
        }
    }

    pub fn u32(&mut self, at: usize, value: u32) {
        self.bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }

    pub fn u64(&mut self, at: usize, value: u64) {
        self.bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
    }

    pub fn ptr(&mut self, at: usize, target: SymbolId) {
        assert!(at % 8 == 0 && at + 8 <= self.bytes.len());
        self.relocations.push((at, target));
    }
}

pub struct Records {
    object: Object<'static>,
    ro: SectionId,
    relro: SectionId,
}

impl Records {
    pub fn new() -> Self {
        let mut object = Object::new(BinaryFormat::Elf, Architecture::X86_64, Endianness::Little);
        let ro = object.section_id(StandardSection::ReadOnlyData);
        let relro = object.add_section(Vec::new(), b".data.rel.ro".to_vec(), SectionKind::Data);
        Self { object, ro, relro }
    }

    pub fn string(&mut self, value: &str) -> SymbolId {
        let value = std::ffi::CString::new(value).expect("qualified string");
        let data = value.as_bytes_with_nul();
        let offset = self.object.append_section_data(self.ro, data, 1);
        self.symbol("", self.ro, offset, data.len())
    }

    pub fn table<T>(
        &mut self,
        name: &str,
        rows: impl IntoIterator<Item = Row<T>>,
    ) -> object::write::Result<SymbolId> {
        let mut rows = rows.into_iter().peekable();
        let section = if rows.peek().is_some_and(|row| !row.relocations.is_empty()) {
            self.relro
        } else {
            self.ro
        };
        let mut start = None;
        let mut bytes = 0;
        for row in rows {
            assert!(section == self.relro || row.relocations.is_empty());
            let offset = self.object.append_section_data(
                section,
                &row.bytes,
                std::mem::align_of::<T>() as u64,
            );
            start.get_or_insert(offset);
            bytes += row.bytes.len();
            for (at, symbol) in row.relocations {
                self.object.add_relocation(
                    section,
                    Relocation {
                        offset: offset + at as u64,
                        symbol,
                        addend: 0,
                        flags: RelocationFlags::Generic {
                            kind: RelocationKind::Absolute,
                            encoding: RelocationEncoding::Generic,
                            size: 64,
                        },
                    },
                )?;
            }
        }
        let offset = start.unwrap_or_else(|| {
            self.object
                .append_section_data(section, &vec![0; size_of::<T>()], 8)
        });
        Ok(self.symbol(name, section, offset, bytes.max(size_of::<T>())))
    }

    pub fn function(&mut self, name: String) -> SymbolId {
        self.object.add_symbol(Symbol {
            name: name.into_bytes(),
            value: 0,
            size: 0,
            kind: SymbolKind::Text,
            scope: SymbolScope::Linkage,
            weak: false,
            section: SymbolSection::Undefined,
            flags: SymbolFlags::None,
        })
    }

    pub fn patch_flags(&mut self, count: usize) {
        let section = self.object.section_id(StandardSection::UninitializedData);
        let size = count.max(1);
        let offset = self.object.append_section_bss(section, size as u64, 1);
        self.symbol("rt_patch_on", section, offset, size);
    }

    pub fn emit(self) -> object::write::Result<Vec<u8>> {
        self.object.write()
    }

    fn symbol(&mut self, name: &str, section: SectionId, offset: u64, size: usize) -> SymbolId {
        self.object.add_symbol(Symbol {
            name: name.as_bytes().to_vec(),
            value: offset,
            size: size as u64,
            kind: SymbolKind::Data,
            scope: if name.is_empty() {
                SymbolScope::Compilation
            } else {
                SymbolScope::Linkage
            },
            weak: false,
            section: SymbolSection::Section(section),
            flags: SymbolFlags::None,
        })
    }
}
