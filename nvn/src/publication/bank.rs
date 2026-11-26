//! The native projection reads original slots under its own shader read footprint.
use super::{
    constant_input::Inputs,
    words::{Form, Input, Shadow, put},
};
use std::{ops::Range, sync::Arc};

#[derive(Clone)]
pub(super) struct Bank {
    source: Arc<Inputs>,
    prefix: usize,
    fixed: Option<Arc<[Range<u32>]>>,
    ignored: [u32; 3],
}

impl Bank {
    pub fn new(
        source: &Arc<Inputs>,
        prefix: usize,
        fixed: Option<&Arc<[Range<u32>]>>,
        ignored: [u32; 3],
    ) -> Self {
        Self {
            source: source.clone(),
            prefix: prefix.min(source.len()),
            fixed: fixed.cloned(),
            ignored,
        }
    }

    fn same_projection(&self, other: &Self) -> bool {
        self.prefix == other.prefix
            && self.ignored == other.ignored
            && same_fixed(self.fixed.as_ref(), other.fixed.as_ref())
    }

    pub fn matches(
        &self,
        source: &Arc<Inputs>,
        prefix: usize,
        fixed: Option<&Arc<[Range<u32>]>>,
        ignored: [u32; 3],
    ) -> bool {
        Arc::ptr_eq(&self.source, source)
            && self.prefix == prefix.min(source.len())
            && self.ignored == ignored
            && same_fixed(self.fixed.as_ref(), fixed)
    }

    fn same_owner(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.source, &other.source) && self.same_projection(other)
    }

    fn words(&self, range: Range<usize>) -> Words<'_> {
        Words {
            bank: self,
            next: range.start,
            end: range.end.min(self.prefix),
            span: self.source.first_span(range.start),
            fixed: self.fixed.as_ref().map_or(0, |ranges| {
                ranges.partition_point(|r| r.end as usize <= range.start)
            }),
        }
    }

    fn changes(&self, old: Option<&Self>, mut visit: impl FnMut(Range<usize>) -> bool) -> bool {
        if let Some(old) = old
            && self.same_projection(old)
            && let Some(mut ranges) = self.source.changed_ranges(&old.source)
        {
            return ranges.all(visit);
        }
        visit(0..self.prefix.max(old.map_or(0, |old| old.prefix)))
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
    next: usize,
    end: usize,
    span: usize,
    fixed: usize,
}

impl Iterator for Words<'_> {
    type Item = (u32, u32);
    fn next(&mut self) -> Option<Self::Item> {
        while self.next < self.end {
            let mut end = self.end;
            if let Some(ranges) = &self.bank.fixed {
                while ranges
                    .get(self.fixed)
                    .is_some_and(|r| r.end as usize <= self.next)
                {
                    self.fixed += 1;
                }
                let range = ranges.get(self.fixed)?;
                self.next = self.next.max((range.start as usize).next_multiple_of(4));
                end = end.min(range.end as usize);
            }
            if let Some((offset, word)) = self.bank.source.next_word(&mut self.span, self.next, end)
            {
                self.next = offset as usize + 4;
                if !self.bank.ignored.contains(&offset) {
                    return Some((offset, word));
                }
            } else {
                self.next = self.next.max(end.next_multiple_of(4));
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
        let Some(old) = shadow.bank() else {
            return false;
        };
        self.same_owner(old)
            || self.changes(Some(old), |range| {
                self.words(range.clone()).eq(old.words(range))
            })
    }

    fn update(self, shadow: &mut Shadow, bytes: &mut [u8], _: usize) -> u64 {
        let Shadow::Bank(prior) = shadow else {
            unreachable!()
        };
        let mut written = 0;
        self.changes(prior.as_ref(), |range| {
            let mut old = prior.iter().flat_map(|p| p.words(range.clone())).peekable();
            for (offset, word) in self.words(range.clone()) {
                while old.peek().is_some_and(|(at, _)| *at < offset) {
                    put(bytes, old.next().unwrap().0 as usize, 0);
                    written += 4;
                }
                if old.peek().is_some_and(|(at, _)| *at == offset) && old.next().unwrap().1 == word
                {
                    continue;
                }
                put(bytes, offset as usize, word);
                written += 4;
            }
            for (offset, _) in old {
                put(bytes, offset as usize, 0);
                written += 4;
            }
            true
        });
        *prior = Some(self);
        written
    }
    fn initialize(self, bytes: &mut [u8]) -> u64 {
        let mut written = 0;
        for (offset, word) in self.words(0..self.prefix) {
            put(bytes, offset as usize, word);
            written += 4;
        }
        written
    }
}
