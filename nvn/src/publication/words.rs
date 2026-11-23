//! Borrow current words; retain only the physical slot's value and scratch capacity.
use crate::Error;

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum Form {
    Sparse,
    Dense,
}

pub(super) enum Shadow {
    Sparse {
        words: Box<[(u32, u32)]>,
        count: usize,
        scratch: Box<[(u32, u32)]>,
    },
    Dense(Box<[u32]>),
}
impl Shadow {
    pub fn new(form: Form, bytes: usize) -> Self {
        match form {
            Form::Sparse => Self::Sparse {
                words: Box::default(),
                count: 0,
                scratch: Box::default(),
            },
            Form::Dense => Self::Dense(vec![0; bytes / 4].into_boxed_slice()),
        }
    }
    pub fn form(&self) -> Form {
        match self {
            Self::Sparse { .. } => Form::Sparse,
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

fn bounds(len: usize) -> Result<(), Error> {
    if len == 0 || !len.is_multiple_of(4) || len > u32::MAX as usize {
        Err(Error::Invalid("resident publication bounds"))
    } else {
        Ok(())
    }
}
fn put(bytes: &mut [u8], offset: usize, word: u32) {
    bytes[offset..offset + 4].copy_from_slice(&word.to_le_bytes());
}

pub(super) struct Sparse<I> {
    words: I,
    count: usize,
}
impl<I: Iterator<Item = (u32, u32)> + Clone> Sparse<I> {
    pub fn new(len: usize, words: I) -> Result<Self, Error> {
        bounds(len)?;
        let mut previous = None;
        let mut count = 0;
        for (offset, word) in words.clone() {
            if !offset.is_multiple_of(4)
                || u64::from(offset) + 4 > len as u64
                || previous.is_some_and(|at| at >= offset)
            {
                return Err(Error::Invalid("resident publication word order"));
            }
            previous = Some(offset);
            count += usize::from(word != 0);
        }
        Ok(Self { words, count })
    }
}
impl<I: Iterator<Item = (u32, u32)> + Clone> Input for Sparse<I> {
    fn form(&self) -> Form {
        Form::Sparse
    }
    fn same(&self, shadow: &Shadow) -> bool {
        let Shadow::Sparse { words, count, .. } = shadow else {
            return false;
        };
        words[..*count]
            .iter()
            .copied()
            .eq(self.words.clone().filter(|(_, word)| *word != 0))
    }
    fn update(self, shadow: &mut Shadow, bytes: &mut [u8], _: usize) -> u64 {
        let Shadow::Sparse {
            words,
            count,
            scratch,
        } = shadow
        else {
            unreachable!()
        };
        // Each block is bounded by the slot's physical word count. Scratch is
        // reusable capacity, not a second retained version or Vec growth policy.
        if scratch.len() < self.count {
            *scratch = Box::default();
            *scratch = vec![(0, 0); self.count].into_boxed_slice();
        }
        for (dst, word) in scratch
            .iter_mut()
            .zip(self.words.filter(|(_, word)| *word != 0))
        {
            *dst = word;
        }
        let mut previous = 0;
        let mut changed = 0;
        for &(offset, word) in &scratch[..self.count] {
            while previous < *count && words[previous].0 < offset {
                put(bytes, words[previous].0 as usize, 0);
                changed += 4;
                previous += 1;
            }
            if previous < *count && words[previous].0 == offset {
                if words[previous].1 != word {
                    put(bytes, offset as usize, word);
                    changed += 4;
                }
                previous += 1;
            } else {
                put(bytes, offset as usize, word);
                changed += 4;
            }
        }
        for &(offset, _) in &words[previous..*count] {
            put(bytes, offset as usize, 0);
            changed += 4;
        }
        std::mem::swap(words, scratch);
        *count = self.count;
        changed
    }
    fn initialize(self, bytes: &mut [u8]) -> u64 {
        for (offset, word) in self.words.filter(|(_, word)| *word != 0) {
            put(bytes, offset as usize, word);
        }
        self.count as u64 * 4
    }
}

pub(super) struct Dense<I> {
    words: I,
    len: usize,
}
impl<I: Iterator<Item = u32> + Clone> Dense<I> {
    pub fn new(len: usize, words: I) -> Result<Self, Error> {
        bounds(len)?;
        if words.clone().count() != len / 4 {
            return Err(Error::Invalid("resident publication record size"));
        }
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
