//! A physical value retains the original input, not a copied sparse shadow.
use super::{
    SparseData,
    words::{Form, Input, Shadow, bounds, put},
};
use crate::Error;
use std::{ops::Range, sync::Arc};

#[derive(Clone)]
enum Source {
    Sparse(SparseData),
    Dense(Arc<[u8]>),
}
#[derive(Clone)]
pub(super) struct Bank {
    source: Source,
    end: usize,
    prefix: usize,
    fixed: Option<Arc<[Range<u32>]>>,
    ignored: [u32; 3],
}
impl Bank {
    pub fn sparse(
        data: &SparseData,
        prefix: usize,
        fixed: Option<&Arc<[Range<u32>]>>,
        ignored: [u32; 3],
    ) -> Result<Self, Error> {
        if data.len() == 0 {
            return Err(Error::Invalid("empty resident bank"));
        }
        let prefix = prefix.min(data.len());
        Ok(Self {
            end: data
                .words()
                .partition_point(|(at, _)| usize::from(*at) < prefix),
            source: Source::Sparse(data.clone()),
            prefix,
            fixed: fixed.cloned(),
            ignored,
        })
    }
    pub fn dense(
        data: &Arc<[u8]>,
        prefix: usize,
        fixed: Option<&Arc<[Range<u32>]>>,
        ignored: [u32; 3],
    ) -> Result<Self, Error> {
        bounds(data.len())?;
        let prefix = prefix.min(data.len());
        Ok(Self {
            end: prefix.div_ceil(4),
            source: Source::Dense(data.clone()),
            prefix,
            fixed: fixed.cloned(),
            ignored,
        })
    }
    pub fn is_sparse(
        &self,
        data: &SparseData,
        prefix: usize,
        fixed: Option<&Arc<[Range<u32>]>>,
        ignored: [u32; 3],
    ) -> bool {
        self.prefix == prefix.min(data.len())
            && self.ignored == ignored
            && same_fixed(self.fixed.as_ref(), fixed)
            && matches!(&self.source, Source::Sparse(owner) if owner.same_owner(data))
    }

    pub fn is_dense(
        &self,
        data: &Arc<[u8]>,
        prefix: usize,
        fixed: Option<&Arc<[Range<u32>]>>,
        ignored: [u32; 3],
    ) -> bool {
        self.prefix == prefix.min(data.len())
            && self.ignored == ignored
            && same_fixed(self.fixed.as_ref(), fixed)
            && matches!(&self.source, Source::Dense(owner) if Arc::ptr_eq(owner, data))
    }
    pub fn len(&self) -> usize {
        match &self.source {
            Source::Sparse(data) => data.len(),
            Source::Dense(data) => data.len(),
        }
    }
    fn words(&self) -> Words<'_> {
        Words {
            bank: self,
            at: 0,
            range: 0,
        }
    }
    fn same(&self, other: &Self) -> bool {
        let same_owner = match (&self.source, &other.source) {
            (Source::Sparse(a), Source::Sparse(b)) => a.same_owner(b),
            (Source::Dense(a), Source::Dense(b)) => Arc::ptr_eq(a, b),
            _ => false,
        };
        (same_owner
            && self.end == other.end
            && self.ignored == other.ignored
            && same_fixed(self.fixed.as_ref(), other.fixed.as_ref()))
            || self.words().eq(other.words())
    }
}

fn same_fixed(a: Option<&Arc<[Range<u32>]>>, b: Option<&Arc<[Range<u32>]>>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => Arc::ptr_eq(a, b) || a == b,
        _ => false,
    }
}

struct Words<'a> {
    bank: &'a Bank,
    at: usize,
    range: usize,
}
impl Iterator for Words<'_> {
    type Item = (u32, u32);
    fn next(&mut self) -> Option<Self::Item> {
        while self.at < self.bank.end {
            let (offset, word) = match &self.bank.source {
                Source::Sparse(data) => {
                    let (offset, word) = data.words()[self.at];
                    (u32::from(offset), word)
                }
                Source::Dense(data) => {
                    let offset = self.at * 4;
                    (
                        offset as u32,
                        u32::from_le_bytes(data[offset..offset + 4].try_into().unwrap()),
                    )
                }
            };
            self.at += 1;
            if let Some(fixed) = &self.bank.fixed {
                while fixed.get(self.range).is_some_and(|r| r.end <= offset) {
                    self.range += 1;
                }
                let r = fixed.get(self.range)?;
                if offset < r.start {
                    // Skip entire unconsumed dense runs; the sparse owner
                    // already visits only the original nonzero payload.
                    if matches!(&self.bank.source, Source::Dense(_)) {
                        self.at = self.at.max((r.start as usize).div_ceil(4));
                    }
                    continue;
                }
            }
            if word != 0 && !self.bank.ignored.contains(&offset) {
                return Some((offset, word));
            }
        }
        None
    }
}

impl Input for Bank {
    fn form(&self) -> Form {
        Form::Bank
    }
    fn same(&self, shadow: &Shadow) -> bool {
        matches!(shadow, Shadow::Bank(Some(prior)) if self.same(prior))
    }
    fn update(self, shadow: &mut Shadow, bytes: &mut [u8], _: usize) -> u64 {
        let Shadow::Bank(prior) = shadow else {
            unreachable!()
        };
        let mut changed = 0;
        {
            let mut old = prior.iter().flat_map(Bank::words).peekable();
            for (offset, word) in self.words() {
                while old.peek().is_some_and(|(at, _)| *at < offset) {
                    put(bytes, old.next().unwrap().0 as usize, 0);
                    changed += 4;
                }
                if old.peek().is_some_and(|(at, _)| *at == offset) {
                    if old.next().unwrap().1 != word {
                        put(bytes, offset as usize, word);
                        changed += 4;
                    }
                } else {
                    put(bytes, offset as usize, word);
                    changed += 4;
                }
            }
            for (offset, _) in old {
                put(bytes, offset as usize, 0);
                changed += 4;
            }
        }
        *prior = Some(self);
        changed
    }
    fn initialize(self, bytes: &mut [u8]) -> u64 {
        let mut written = 0;
        for (offset, word) in self.words() {
            put(bytes, offset as usize, word);
            written += 4;
        }
        written
    }
}
