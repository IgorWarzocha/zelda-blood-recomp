//! Source byte addressing reads original COW register tables. Table identity,
//! a local override and a submit-resolved handle are the only binding inputs.
use super::*;
use crate::graphics::guest_shaders::banks::tables::Selected;

pub(in crate::graphics::guest_shaders) struct Section {
    byte: usize,
    pub root: usize,
    words: usize,
    source: n::PrivateWordSource,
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
                let source = layout.word_source(byte);
                if source == n::PrivateWordSource::Literal(0) {
                    continue;
                }
                if let Some(last) = sections.last_mut().filter(|s| {
                    let end = s.byte + s.words * 4;
                    // Two source spans from the same table can bracket the
                    // one zero padding word between consecutive buffer slots.
                    let padded = end + 4 == byte
                        && matches!(
                            source,
                            n::PrivateWordSource::Table(_) | n::PrivateWordSource::Overlay { .. }
                        );
                    s.source == source
                        && (end == byte || padded)
                        && s.root + (byte - s.byte) == root
                        && s.byte >= range.logical
                }) {
                    last.words = (byte - last.byte) / 4 + 1;
                } else {
                    sections.push(Section {
                        byte,
                        root,
                        words: 1,
                        source,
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
    pub(in crate::graphics::guest_shaders) fn section_words(
        &self,
        section: &Section,
        prior: Option<&[u32]>,
    ) -> Option<Arc<[u32]>> {
        match section.source {
            n::PrivateWordSource::Table(index) => {
                let index = usize::from(index);
                let run = &self.declaration.layout.runs()[index];
                let table = &self.tables[index];
                changed_words(
                    run.section_words(section.byte, section.words, |slot, lane| {
                        table.word(slot, lane)
                    }),
                    prior,
                )
            }
            n::PrivateWordSource::Launch(index) => {
                Some(Arc::from([self.launch[usize::from(index)]]))
            }
            n::PrivateWordSource::Literal(value) => {
                Some(std::iter::repeat_n(value, section.words).collect())
            }
            n::PrivateWordSource::Overlay { .. } => changed_words(
                (0..section.words).map(|i| {
                    self.word(section.byte + i * 4)
                        .expect("source section within bank")
                }),
                prior,
            ),
        }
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
        let (mut changed, launch) = match section.source {
            n::PrivateWordSource::Table(i) => return self.same_table(prior, usize::from(i)),
            n::PrivateWordSource::Launch(i) => {
                let i = usize::from(i);
                return self.launch[i] == prior.launch[i];
            }
            n::PrivateWordSource::Literal(_) => return true,
            n::PrivateWordSource::Overlay { tables, launch } => (tables, launch),
        };
        while changed != 0 {
            let i = changed.trailing_zeros() as usize;
            if !self.same_table(prior, i) {
                return false;
            }
            changed &= changed - 1;
        }
        let mut changed = launch;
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

fn changed_words(
    mut words: impl Iterator<Item = u32>,
    prior: Option<&[u32]>,
) -> Option<Arc<[u32]>> {
    let Some(prior) = prior else {
        return Some(words.collect());
    };
    // The same source declaration fixes the extent. Only the first changed
    // value needs a new section; the matching prefix is already available.
    for (at, &before) in prior.iter().enumerate() {
        let word = words.next().expect("matching source section extent");
        if word != before {
            return Some(
                prior[..at]
                    .iter()
                    .copied()
                    .chain(std::iter::once(word))
                    .chain(words)
                    .collect(),
            );
        }
    }
    None
}
