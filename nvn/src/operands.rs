//! One shader-visible image, placed at the address used by its physical command.
use crate::{Error, PhysicalSlice, Preparation, context::Context, upload_arena::Uploads};
use std::sync::{Arc, Mutex, OnceLock, Weak};

#[derive(Clone, Copy)]
pub enum OperandPlacement {
    Immutable,
    ComputePatch,
    DrawPatch,
}

pub struct StageOperandImage {
    contents: Arc<Contents>,
    ctx: Arc<Context>,
    arena: Arc<Uploads>,
    store: Arc<crate::publication::Store>,
    ordinary: OnceLock<crate::publication::ResidentImage>,
    placing: Mutex<()>,
}

/// Retired generated commands may retain their last CPU words. They retain
/// neither the device nor a previous invocation's physical buffer or map.
pub(crate) struct Contents {
    prefix: Box<[u32]>,
    dense: Vec<(usize, Arc<[u32]>)>,
    relocations: Vec<(usize, usize)>,
    pub(crate) bytes: usize,
}

impl StageOperandImage {
    pub fn new(
        device: &Preparation,
        words: Vec<u32>,
        relocations: Vec<(usize, usize)>,
    ) -> Result<Arc<Self>, Error> {
        let total = words.len();
        Self::with_dense(device, words, total, Vec::new(), relocations)
    }

    pub fn with_dense(
        device: &Preparation,
        prefix: Vec<u32>,
        total_words: usize,
        dense: Vec<(usize, Arc<[u32]>)>,
        mut relocations: Vec<(usize, usize)>,
    ) -> Result<Arc<Self>, Error> {
        let bytes = total_words
            .checked_mul(4)
            .ok_or(Error::Invalid("stage operand extent"))?;
        if prefix.len() < 88 || prefix.len() > total_words || bytes > u32::MAX as usize {
            return Err(Error::Invalid("stage operand header or extent"));
        }
        let mut end = prefix.len() * 4;
        for (start, words) in &dense {
            if *start < end || !start.is_multiple_of(4) {
                return Err(Error::Invalid("overlapping stage operand components"));
            }
            end = start
                .checked_add(std::mem::size_of_val(&**words))
                .filter(|&end| end <= bytes)
                .ok_or(Error::Invalid("stage operand component extent"))?;
        }
        relocations.sort_unstable();
        let mut last = 0;
        for &(word, target) in &relocations {
            if word < last || word >= 87 || target >= bytes || !target.is_multiple_of(4) {
                return Err(Error::Invalid("stage operand relocation"));
            }
            last = word + 2;
        }
        Ok(Arc::new(Self {
            contents: Arc::new(Contents {
                prefix: prefix.into_boxed_slice(),
                dense,
                relocations,
                bytes,
            }),
            ctx: device.context().clone(),
            arena: device.0.shader_data.clone(),
            store: device.0.publications.clone(),
            ordinary: OnceLock::new(),
            placing: Mutex::new(()),
        }))
    }

    pub fn nominate_dormant_inputs(&self, owner: &Arc<dyn crate::DormantInputs>) -> bool {
        self.store.nominate(owner)
    }

    /// Scene companions use their own header and exact ordered word overrides.
    pub fn fork(&self, prefix: Vec<u32>, writes: &[(usize, u32)]) -> Result<Arc<Self>, Error> {
        if prefix.len() != self.contents.prefix.len() {
            return Err(Error::Invalid("scene operand header extent"));
        }
        let mut sections = self.contents.dense.clone();
        for &(at, value) in writes {
            if at < prefix.len() * 4 || at >= self.contents.bytes || !at.is_multiple_of(4) {
                return Err(Error::Invalid("scene operand patch extent"));
            }
            let next = sections.partition_point(|(start, _)| *start <= at);
            if let Some((start, words)) = next.checked_sub(1).map(|i| &mut sections[i]) {
                let word = (at - *start) / 4;
                if word < words.len() {
                    if words[word] != value {
                        Arc::make_mut(words)[word] = value;
                    }
                    continue;
                }
            }
            if value != 0 {
                sections.insert(next, (at, Arc::from([value])));
            }
        }
        Ok(Arc::new(Self {
            contents: Arc::new(Contents {
                prefix: prefix.into_boxed_slice(),
                dense: sections,
                relocations: self.contents.relocations.clone(),
                bytes: self.contents.bytes,
            }),
            ctx: self.ctx.clone(),
            arena: self.arena.clone(),
            store: self.store.clone(),
            ordinary: Default::default(),
            placing: Default::default(),
        }))
    }

    pub fn on_device(&self, device: &Preparation) -> bool {
        Arc::ptr_eq(&self.ctx, device.context())
    }

    pub fn same_contents(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.ctx, &other.ctx) && self.contents.same(&other.contents)
    }

    pub(crate) fn contents(&self) -> &Arc<Contents> {
        &self.contents
    }

    pub fn place(&self, mode: OperandPlacement) -> Result<PhysicalSlice, Error> {
        if !matches!(mode, OperandPlacement::Immutable) {
            return self.allocate(mode);
        }
        if let Some(placed) = self.ordinary.get() {
            return Ok(placed.slice());
        }
        let _placing = self.placing.lock().unwrap();
        if let Some(placed) = self.ordinary.get() {
            return Ok(placed.slice());
        }
        let placed = crate::publication::ResidentImage::place(
            &self.store,
            &self.ctx,
            &self.contents,
            || self.allocate(mode),
        )?;
        let result = placed.slice();
        assert!(self.ordinary.set(placed).is_ok());
        Ok(result)
    }

    fn allocate(&self, mode: OperandPlacement) -> Result<PhysicalSlice, Error> {
        let span = match mode {
            OperandPlacement::Immutable => self
                .arena
                .reserve_retained(&self.ctx, self.contents.bytes)?,
            _ => self.arena.reserve(&self.ctx, self.contents.bytes)?,
        };
        crate::program::shader_data::initialize(&span, |bda, bytes| {
            self.contents.publish(bda, None, |at, data| {
                bytes[at..at + data.len()].copy_from_slice(data);
                Ok(())
            })
        })?;
        Ok(match mode {
            OperandPlacement::Immutable => PhysicalSlice::private(span, false),
            OperandPlacement::ComputePatch => PhysicalSlice::private(span, true),
            OperandPlacement::DrawPatch => PhysicalSlice::draw_operand(span),
        })
    }
}

impl Contents {
    fn same(&self, other: &Self) -> bool {
        self.bytes == other.bytes
            && self.prefix == other.prefix
            && self.relocations == other.relocations
            && self.dense.len() == other.dense.len()
            && self
                .dense
                .iter()
                .zip(&other.dense)
                .all(|((at, a), (next, b))| at == next && (Arc::ptr_eq(a, b) || a == b))
    }

    pub(crate) fn publish(
        &self,
        address: u64,
        previous: Option<&Self>,
        mut write: impl FnMut(usize, &[u8]) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let same_layout = previous.filter(|old| {
            self.bytes == old.bytes
                && self.prefix.len() == old.prefix.len()
                && self.dense.len() == old.dense.len()
                && self
                    .dense
                    .iter()
                    .zip(&old.dense)
                    .all(|((at, a), (to, b))| at == to && a.len() == b.len())
        });
        // Relocations are emitted at the final address. A changed relocation
        // list can turn a prior pointer back into ordinary words and vice versa.
        let prior = same_layout.filter(|old| self.relocations == old.relocations);
        let mut first = 0;
        for &(word, target) in &self.relocations {
            write_changed(
                first * 4,
                &self.prefix[first..word],
                prior.map(|old| &old.prefix[first..word]),
                &mut write,
            )?;
            if prior.is_none() {
                let ptr = address
                    .checked_add(target as u64)
                    .ok_or(Error::Invalid("stage operand address overflow"))?;
                write(word * 4, &ptr.to_le_bytes())?;
            }
            first = word + 2;
        }
        write_changed(
            first * 4,
            &self.prefix[first..],
            prior.map(|old| &old.prefix[first..]),
            &mut write,
        )?;
        let mut end = self.prefix.len() * 4;
        for (i, (at, words)) in self.dense.iter().enumerate() {
            if same_layout.is_none() {
                zero_gap(end, *at, &mut write)?;
            }
            if same_layout.is_none_or(|old| !Arc::ptr_eq(words, &old.dense[i].1)) {
                write_changed(
                    *at,
                    words,
                    same_layout.map(|old| &*old.dense[i].1),
                    &mut write,
                )?;
            }
            end = at + std::mem::size_of_val(&**words);
        }
        if same_layout.is_none() {
            zero_gap(end, self.bytes, &mut write)?;
        }
        Ok(())
    }
}

fn write_changed(
    base: usize,
    words: &[u32],
    previous: Option<&[u32]>,
    write: &mut impl FnMut(usize, &[u8]) -> Result<(), Error>,
) -> Result<(), Error> {
    let Some(old) = previous else {
        return if words.is_empty() {
            Ok(())
        } else {
            write(base, word_bytes(words))
        };
    };
    let mut at = 0;
    while at < words.len() {
        if old[at] == words[at] {
            at += 1;
            continue;
        }
        let first = at;
        at += 1;
        while at < words.len() && old[at] != words[at] {
            at += 1;
        }
        write(base + first * 4, word_bytes(&words[first..at]))?;
    }
    Ok(())
}

fn zero_gap(
    mut first: usize,
    end: usize,
    write: &mut impl FnMut(usize, &[u8]) -> Result<(), Error>,
) -> Result<(), Error> {
    static ZERO: [u8; 256] = [0; 256];
    while first < end {
        let count = (end - first).min(ZERO.len());
        write(first, &ZERO[..count])?;
        first += count;
    }
    Ok(())
}

fn word_bytes(words: &[u32]) -> &[u8] {
    assert!(cfg!(target_endian = "little"));
    // u32 has no padding and the slice remains borrowed throughout the copy.
    unsafe { std::slice::from_raw_parts(words.as_ptr().cast(), std::mem::size_of_val(words)) }
}

#[derive(Clone)]
pub enum StageRoot {
    Physical(PhysicalSlice),
    Image(Arc<StageOperandImage>),
}

impl StageRoot {
    pub(crate) fn address(&self) -> Result<u64, Error> {
        match self {
            Self::Physical(slice) => Ok(slice.address()),
            Self::Image(image) => Ok(image.place(OperandPlacement::Immutable)?.address()),
        }
    }

    pub(crate) fn belongs(&self, ctx: &Arc<Context>) -> bool {
        Arc::ptr_eq(
            ctx,
            match self {
                Self::Physical(slice) => &slice.span.buffer.ctx,
                Self::Image(image) => &image.ctx,
            },
        )
    }
}

/// An ordinary command bakes a BDA. Only the same image can lend its
/// immutable placement; equality of bytes alone cannot revive that address.
enum FixedRoot {
    Physical(u64),
    Image(Weak<StageOperandImage>),
}

pub(crate) struct FixedRoots(Vec<(u8, FixedRoot)>);
impl FixedRoots {
    pub(crate) fn new(roots: &[(u8, StageRoot)]) -> Self {
        Self(
            roots
                .iter()
                .map(|(stage, root)| {
                    (
                        *stage,
                        match root {
                            StageRoot::Physical(slice) => FixedRoot::Physical(slice.address()),
                            StageRoot::Image(image) => FixedRoot::Image(Arc::downgrade(image)),
                        },
                    )
                })
                .collect(),
        )
    }

    pub(crate) fn matches(&self, roots: &[(u8, StageRoot)]) -> bool {
        self.0.len() == roots.len()
            && self.0.iter().zip(roots).all(|((a, old), (b, root))| {
                a == b
                    && match (old, root) {
                        (FixedRoot::Physical(address), StageRoot::Physical(slice)) => {
                            *address == slice.address()
                        }
                        (FixedRoot::Image(previous), StageRoot::Image(image)) => {
                            previous.as_ptr() == Arc::as_ptr(image)
                        }
                        _ => false,
                    }
            })
    }

    pub(crate) fn bytes(&self) -> u64 {
        (self.0.capacity() * std::mem::size_of::<(u8, FixedRoot)>()) as u64
    }
}

impl crate::ShaderPacket {
    pub(crate) fn root_addresses(&self) -> Result<[u64; 8], Error> {
        let mut addresses = [0; 8];
        for (stage, root) in self.roots.iter() {
            *addresses
                .get_mut(*stage as usize)
                .ok_or(Error::Invalid("shader root position"))? = root.address()?;
        }
        Ok(addresses)
    }
}
