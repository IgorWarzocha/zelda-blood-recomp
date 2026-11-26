//! Source byte addressing reads original COW register tables. Table identity,
//! a local override and a submit-resolved handle are the only binding inputs.
use super::*;
use crate::graphics::guest_shaders::banks::tables::Selected;

pub(in crate::graphics::guest_shaders) struct Section {
    pub byte: usize,
    pub root: usize,
    pub words: usize,
    tables: u16,
    launch: u8,
}

pub(super) struct Declaration {
    pub layout: n::PrivateBankLayout,
    sections: Box<[Section]>,
}

impl Declaration {
    pub fn new(layout: n::PrivateBankLayout, ranges: &[n::OperandRange]) -> Arc<Self> {
        let mut sections: Vec<Section> = Vec::new();
        for range in ranges {
            for offset in (0..range.bytes).step_by(4) {
                let byte = range.logical + offset;
                let root = range.root + offset;
                let (tables, launch) = layout.dependencies(byte);
                if tables == 0 && launch == 0 && layout.word(byte, &[0; 6], |_, _, _| 0) == Some(0)
                {
                    continue;
                }
                if let Some(last) = sections.last_mut().filter(|s| {
                    s.tables == tables
                        && s.launch == launch
                        && s.byte + s.words * 4 <= byte
                        && byte - (s.byte + s.words * 4) <= 4
                        && s.root + (byte - s.byte) == root
                        && s.byte >= range.logical
                }) {
                    last.words = (byte - last.byte) / 4 + 1;
                } else {
                    sections.push(Section {
                        byte,
                        root,
                        words: 1,
                        tables,
                        launch,
                    });
                }
            }
        }
        Arc::new(Self {
            layout,
            sections: sections.into(),
        })
    }

    pub fn retained_bytes(&self) -> usize {
        std::mem::size_of_val(self)
            + std::mem::size_of_val(&*self.sections)
            + std::mem::size_of_val(self.layout.runs())
    }

    pub fn select(
        self: &Arc<Self>,
        input: &dyn BindingRead,
        launch: [u32; 6],
        prior: Option<&Arc<RegisterBank>>,
    ) -> Result<Option<Arc<RegisterBank>>, BootFault> {
        let mut changed: Option<Vec<Arc<Selected>>> = None;
        for (index, run) in self.layout.runs().iter().enumerate() {
            let mask = u128::MAX >> (128 - run.count);
            let old = prior.map(|prior| &prior.tables[index]);
            let selected =
                input
                    .table_sources(run.table, mask)
                    .select(input, run.count as u8, old)?;
            match selected {
                Some(table) => changed
                    .get_or_insert_with(|| {
                        let mut tables = Vec::with_capacity(self.layout.runs().len());
                        if let Some(prior) = prior {
                            tables.extend_from_slice(&prior.tables[..index]);
                        }
                        tables
                    })
                    .push(table),
                None => {
                    if let Some(tables) = &mut changed {
                        tables.push(old.unwrap().clone());
                    }
                }
            }
        }
        if let Some(old) = prior
            && changed.is_none()
            && old.launch == launch
        {
            return Ok(None);
        }
        let tables = changed
            .map(Arc::from)
            .unwrap_or_else(|| prior.map_or_else(Arc::default, |old| old.tables.clone()));
        Ok(Some(Arc::new(RegisterBank {
            declaration: self.clone(),
            tables,
            launch,
        })))
    }
}

pub(in crate::graphics) struct RegisterBank {
    declaration: Arc<Declaration>,
    tables: Arc<[Arc<Selected>]>,
    launch: [u32; 6],
}

impl RegisterBank {
    pub fn len(&self) -> usize {
        self.declaration.layout.len()
    }
    pub fn word(&self, byte: usize) -> Option<u32> {
        self.declaration
            .layout
            .word(byte, &self.launch, |run, slot, lane| {
                self.tables[run].word(slot, lane)
            })
    }
    pub(in crate::graphics::guest_shaders) fn sections(&self) -> &[Section] {
        &self.declaration.sections
    }
    pub(in crate::graphics::guest_shaders) fn same_declaration(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.declaration, &other.declaration)
    }
    pub(in crate::graphics::guest_shaders) fn same_table(
        &self,
        other: &Self,
        index: usize,
    ) -> bool {
        Arc::ptr_eq(&self.tables, &other.tables)
            || Arc::ptr_eq(&self.tables[index], &other.tables[index])
    }
    pub(in crate::graphics::guest_shaders) fn buffer_ranges(
        &self,
        run: usize,
    ) -> impl Iterator<Item = Range> + '_ {
        self.tables[run].ranges()
    }
    pub(in crate::graphics::guest_shaders) fn same_section(
        &self,
        prior: &Self,
        section: &Section,
    ) -> bool {
        let mut changed = section.tables;
        while changed != 0 {
            let i = changed.trailing_zeros() as usize;
            if !self.same_table(prior, i) {
                return false;
            }
            changed &= changed - 1;
        }
        let mut changed = section.launch;
        while changed != 0 {
            let i = changed.trailing_zeros() as usize;
            if self.launch[i] != prior.launch[i] {
                return false;
            }
            changed &= changed - 1;
        }
        true
    }
}
