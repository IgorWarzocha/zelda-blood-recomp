//! Publication values share one storage owner; fixed records keep a dense shadow.
use super::bank::Bank;
use crate::Error;
use std::sync::Arc;

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum Form {
    Bank,
    Dense,
}

pub(super) enum Shadow {
    Bank(Option<Bank>),
    Dense(Arc<[u32]>),
}
impl Shadow {
    pub fn bank(&self) -> Option<&Bank> {
        match self {
            Self::Bank(bank) => bank.as_ref(),
            _ => None,
        }
    }

    pub fn new(form: Form, bytes: usize) -> Self {
        match form {
            Form::Bank => Self::Bank(None),
            Form::Dense => Self::Dense(vec![0; bytes / 4].into()),
        }
    }
    pub fn form(&self) -> Form {
        match self {
            Self::Bank(_) => Form::Bank,
            Self::Dense(_) => Form::Dense,
        }
    }
}

pub(super) trait Input {
    fn form(&self) -> Form;
    fn same(&self, shadow: &Shadow) -> bool;
    fn update(self, shadow: &mut Shadow, bytes: &mut [u8], old_len: usize) -> u64;
    fn initialize(self, bytes: &mut [u8]) -> u64;
}

pub(super) fn bounds(len: usize) -> Result<(), Error> {
    if len == 0 || !len.is_multiple_of(4) || len > u32::MAX as usize {
        Err(Error::Invalid("resident publication bounds"))
    } else {
        Ok(())
    }
}
pub(super) fn put(bytes: &mut [u8], offset: usize, word: u32) {
    bytes[offset..offset + 4].copy_from_slice(&word.to_le_bytes());
}

pub(super) struct Dense<I> {
    words: I,
    len: usize,
}
impl<I: Iterator<Item = u32> + Clone> Dense<I> {
    pub fn new(len: usize, words: I) -> Result<Self, Error> {
        bounds(len)?;
        Ok(Self { words, len })
    }
}
impl<I: Iterator<Item = u32> + Clone> Input for Dense<I> {
    fn form(&self) -> Form {
        Form::Dense
    }
    fn same(&self, shadow: &Shadow) -> bool {
        let Shadow::Dense(words) = shadow else {
            return false;
        };
        words[..self.len / 4].iter().copied().eq(self.words.clone())
    }
    fn update(self, shadow: &mut Shadow, bytes: &mut [u8], old_len: usize) -> u64 {
        let Shadow::Dense(words) = shadow else {
            unreachable!()
        };
        let words = Arc::make_mut(words);
        let mut changed = 0;
        for (i, word) in self.words.enumerate() {
            if words[i] != word {
                put(bytes, i * 4, word);
                words[i] = word;
                changed += 4;
            }
        }
        for (i, old) in words
            .iter_mut()
            .enumerate()
            .take(old_len / 4)
            .skip(self.len / 4)
        {
            if *old != 0 {
                put(bytes, i * 4, 0);
                *old = 0;
                changed += 4;
            }
        }
        changed
    }
    fn initialize(self, bytes: &mut [u8]) -> u64 {
        let mut written = 0;
        for (i, word) in self.words.enumerate() {
            if word != 0 {
                put(bytes, i * 4, word);
                written += 4;
            }
        }
        written
    }
}
