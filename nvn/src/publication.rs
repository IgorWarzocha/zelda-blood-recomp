//! Transient immutable shader inputs published into a lock-free thread-local
//! ReBAR slab ring. Payloads are assembled in L1 RAM and written via a single
//! sequential WC memcpy; slabs recycle only after exact GPU completion.
use crate::{Error, PhysicalInputs, PhysicalReadRole, PhysicalSlice, PhysicalUse, Preparation};
use std::{mem::MaybeUninit, ops::Range, sync::Arc};
mod retirement;
mod sparse;
mod storage;
pub use retirement::{DormantInputs, DormantReceipt};
pub use sparse::SparseData;
pub(crate) use storage::{PhysicalCharge, Registry, Store, release_thread_local};

const STACK_SCRATCH_BYTES: usize = 4096;

const INLINE_ROOT_WORDS: usize = 98;

#[derive(Clone)]
enum RootWords {
    Inline([u32; INLINE_ROOT_WORDS]),
    Dynamic(Arc<[u32]>),
}

/// Original CPU-published words for a shader root whose address is private
/// and whose header cannot be patched by a GPU producer.
#[derive(Clone)]
pub struct ImmutableRoot {
    pub(crate) source_address: u64,
    words: RootWords,
    pub(crate) len: usize,
}

impl ImmutableRoot {
    pub(crate) fn bytes(&self) -> &[u8] {
        // Publication's exact words in the runtime's little-endian ABI.
        assert!(cfg!(target_endian = "little"));
        let words: &[u32] = match &self.words {
            RootWords::Inline(words) => words,
            RootWords::Dynamic(words) => words,
        };
        unsafe { std::slice::from_raw_parts(words.as_ptr().cast(), self.len) }
    }

    pub(crate) fn same_storage(&self, other: &Self) -> bool {
        match (&self.words, &other.words) {
            (RootWords::Dynamic(a), RootWords::Dynamic(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}

/// Lightweight publication handle. Holds zero GPU buffers or slab references;
/// retains only the last CPU root words for dynamic non-88 root sizes.
#[derive(Default)]
pub struct DataPublication {
    last_root: Option<Arc<[u32]>>,
}

impl Preparation {
    pub fn has_dormant_input_room(&self) -> bool {
        false
    }

    pub fn nominate_dormant_inputs(
        &self,
        _owner: &Arc<dyn DormantInputs>,
        _receipt: &Arc<DormantReceipt>,
        _prior_refusal: bool,
    ) -> bool {
        false
    }
}

impl DataPublication {
    pub fn inputs(&mut self, slice: PhysicalSlice, read_role: PhysicalReadRole) -> PhysicalInputs {
        PhysicalInputs::single(PhysicalUse {
            range: slice,
            write: false,
            read_role,
        })
    }

    pub fn nominate_dormant_inputs(
        &self,
        _owner: &Arc<dyn DormantInputs>,
        _receipt: &Arc<DormantReceipt>,
    ) -> Option<bool> {
        None
    }

    /// ReBAR slab publications are strictly transient and never pinned by callers.
    pub fn retained(&self) -> bool {
        false
    }

    pub fn lend(&self, _device: &Preparation) -> Result<Option<PhysicalSlice>, Error> {
        Ok(None)
    }

    /// Publish a view of the original validated sparse input. Unselected and
    /// omitted words are zero; assembled in L1 RAM and streamed in one WC memcpy.
    pub fn publish_sparse(
        &mut self,
        device: &Preparation,
        data: &SparseData,
        prefix: usize,
        fixed: Option<&Arc<[Range<u32>]>>,
        ignored: [u32; 3],
    ) -> Result<PhysicalSlice, Error> {
        let len = data.len();
        if len == 0 {
            return Err(Error::Invalid("empty resident bank"));
        }
        let probe = data.trace_publication();
        let limit = prefix.min(len);
        let fill = |buf: &mut [u8]| {
            let fixed_slice = fixed.map(|ranges| ranges.as_ref());
            let mut range_idx = 0usize;
            for &(offset_u16, word) in data.words() {
                let offset = usize::from(offset_u16);
                if offset >= limit {
                    break;
                }
                if word == 0 {
                    continue;
                }
                let offset_u32 = u32::from(offset_u16);
                if let Some(ranges) = fixed_slice {
                    while ranges.get(range_idx).is_some_and(|r| r.end <= offset_u32) {
                        range_idx += 1;
                    }
                    let Some(r) = ranges.get(range_idx) else {
                        break;
                    };
                    if offset_u32 < r.start {
                        continue;
                    }
                }
                if !ignored.contains(&offset_u32) {
                    buf[offset..offset + 4].copy_from_slice(&word.to_le_bytes());
                }
            }
        };
        let (slice, kind) = publish_assembled(device, len, fill)?;
        sparse_trace(probe, kind, &slice, len as u64);
        Ok(slice)
    }

    /// Publish a view of an immutable dense bank without CPU reads from WC memory.
    pub fn publish_bytes(
        &mut self,
        device: &Preparation,
        data: &Arc<[u8]>,
        prefix: usize,
        fixed: Option<&Arc<[Range<u32>]>>,
        ignored: [u32; 3],
    ) -> Result<PhysicalSlice, Error> {
        let len = data.len();
        bounds(len)?;
        // Common fast path: whole dense bank with no masking -> direct single WC memcpy.
        if fixed.is_none() && prefix >= len && ignored == [u32::MAX; 3] {
            let (slice, _) =
                storage::publish(&device.0.publications, device.context(), len, |dst| {
                    unsafe { std::ptr::copy_nonoverlapping(data.as_ptr(), dst, len) };
                })?;
            return Ok(slice);
        }
        let copy_len = (prefix.min(len).div_ceil(4) * 4).min(len);
        let (slice, _) = publish_assembled(device, len, |buf| {
            if let Some(ranges) = fixed {
                for r in ranges.iter() {
                    let start = (r.start as usize).div_ceil(4) * 4;
                    let end = ((r.end as usize).div_ceil(4) * 4).min(copy_len);
                    if start < end {
                        buf[start..end].copy_from_slice(&data[start..end]);
                    }
                }
            } else {
                buf[..copy_len].copy_from_slice(&data[..copy_len]);
            }
            for &at in &ignored {
                if at != u32::MAX && at.is_multiple_of(4) {
                    let at = at as usize;
                    if at + 4 <= copy_len {
                        buf[at..at + 4].fill(0);
                    }
                }
            }
        })?;
        Ok(slice)
    }

    /// Each original typed row supplies its complete words. Assembled in L1 RAM
    /// and copied sequentially into the thread-local ReBAR slab.
    pub fn publish_rows<R, const WORDS: usize>(
        &mut self,
        device: &Preparation,
        rows: &[R],
        words: fn(&R) -> [u32; WORDS],
    ) -> Result<PhysicalSlice, Error> {
        assert!(cfg!(target_endian = "little"));
        let word_count = rows
            .len()
            .checked_mul(WORDS)
            .ok_or(Error::Invalid("resident publication record size"))?;
        let len = word_count
            .checked_mul(4)
            .ok_or(Error::Invalid("resident publication record size"))?;
        bounds(len)?;
        if len <= STACK_SCRATCH_BYTES {
            let mut stack = [MaybeUninit::<u32>::uninit(); STACK_SCRATCH_BYTES / 4];
            let mut cursor = 0usize;
            for row in rows {
                let w = words(row);
                for word in w {
                    stack[cursor].write(word);
                    cursor += 1;
                }
            }
            let (slice, _) = storage::publish(
                &device.0.publications,
                device.context(),
                len,
                |dst| unsafe {
                    std::ptr::copy_nonoverlapping(stack.as_ptr().cast::<u8>(), dst, len);
                },
            )?;
            return Ok(slice);
        }
        let mut scratch = Vec::<u32>::with_capacity(word_count);
        for row in rows {
            scratch.extend_from_slice(&words(row));
        }
        let (slice, _) = storage::publish(
            &device.0.publications,
            device.context(),
            len,
            |dst| unsafe {
                std::ptr::copy_nonoverlapping(scratch.as_ptr().cast::<u8>(), dst, len);
            },
        )?;
        Ok(slice)
    }

    pub fn publish_root<const WORDS: usize>(
        &mut self,
        device: &Preparation,
        words: [u32; WORDS],
    ) -> Result<(PhysicalSlice, Option<ImmutableRoot>), Error> {
        assert!(cfg!(target_endian = "little"));
        let len = WORDS
            .checked_mul(4)
            .ok_or(Error::Invalid("resident publication record size"))?;
        bounds(len)?;
        let (root, _) = storage::publish(
            &device.0.publications,
            device.context(),
            len,
            |dst| unsafe {
                std::ptr::copy_nonoverlapping(words.as_ptr().cast::<u8>(), dst, len);
            },
        )?;
        let words = if WORDS <= INLINE_ROOT_WORDS {
            let mut inline = [0u32; INLINE_ROOT_WORDS];
            inline[..WORDS].copy_from_slice(&words);
            RootWords::Inline(inline)
        } else {
            let shared = match &self.last_root {
                Some(prior) if prior.as_ref() == words.as_slice() => prior.clone(),
                _ => {
                    let arc: Arc<[u32]> = Arc::from(words);
                    self.last_root = Some(arc.clone());
                    arc
                }
            };
            RootWords::Dynamic(shared)
        };
        let receipt = ImmutableRoot {
            source_address: root.address(),
            words,
            len,
        };
        Ok((root, Some(receipt)))
    }

    /// Directly publish a `&[u32]` slice to the thread-local ReBAR slab without
    /// intermediate stack scratch or `&mut DataPublication` state.
    pub fn publish_words_slice(
        device: &Preparation,
        words: &[u32],
    ) -> Result<PhysicalSlice, Error> {
        assert!(cfg!(target_endian = "little"));
        let len = words
            .len()
            .checked_mul(4)
            .ok_or(Error::Invalid("resident publication record size"))?;
        bounds(len)?;
        let (slice, _) = storage::publish(
            &device.0.publications,
            device.context(),
            len,
            |dst| unsafe {
                std::ptr::copy_nonoverlapping(words.as_ptr().cast::<u8>(), dst, len);
            },
        )?;
        Ok(slice)
    }

    /// Directly publish an inline `ImmutableRoot` (`WORDS <= 90`) without
    /// `&mut DataPublication` TLS borrow or heap `Arc<[u32]>` allocation.
    pub fn publish_root_inline<const WORDS: usize>(
        device: &Preparation,
        words: [u32; WORDS],
    ) -> Result<(PhysicalSlice, ImmutableRoot), Error> {
        assert!(cfg!(target_endian = "little"));
        assert!(WORDS <= INLINE_ROOT_WORDS);
        let len = WORDS * 4;
        let (root, _) = storage::publish(
            &device.0.publications,
            device.context(),
            len,
            |dst| unsafe {
                std::ptr::copy_nonoverlapping(words.as_ptr().cast::<u8>(), dst, len);
            },
        )?;
        let mut inline = [0u32; INLINE_ROOT_WORDS];
        inline[..WORDS].copy_from_slice(&words);
        let receipt = ImmutableRoot {
            source_address: root.address(),
            words: RootWords::Inline(inline),
            len,
        };
        Ok((root, receipt))
    }

    /// Publish `root_words` and trailing `hint_words` together in ONE single
    /// ReBAR `PhysicalSlice`, patching the root's hint BDA and count in place
    /// so draws never carry a second private `PhysicalUse` for SSBO hints.
    pub fn publish_root_with_hints<const WORDS: usize>(
        device: &Preparation,
        mut root_words: [u32; WORDS],
        hint_words: &[u32],
        hint_addr_word: usize,
        hint_count_word: usize,
        hint_count: u32,
    ) -> Result<PhysicalSlice, Error> {
        assert!(cfg!(target_endian = "little"));
        let hint_offset_words = WORDS.next_multiple_of(4);
        let total_words = hint_offset_words
            .checked_add(hint_words.len())
            .ok_or(Error::Invalid("resident publication record size"))?;
        let len = total_words
            .checked_mul(4)
            .ok_or(Error::Invalid("resident publication record size"))?;
        bounds(len)?;
        let hint_offset_bytes = (hint_offset_words * 4) as u64;
        let (slice, _) = storage::publish_with_address(
            &device.0.publications,
            device.context(),
            len,
            |bda, dst| {
                let hint_bda = bda + hint_offset_bytes;
                root_words[hint_addr_word] = hint_bda as u32;
                root_words[hint_addr_word + 1] = (hint_bda >> 32) as u32;
                root_words[hint_count_word] = hint_count;
                unsafe {
                    std::ptr::copy_nonoverlapping(root_words.as_ptr().cast::<u8>(), dst, WORDS * 4);
                    let pad = (hint_offset_words - WORDS) * 4;
                    if pad != 0 {
                        std::ptr::write_bytes(dst.add(WORDS * 4), 0, pad);
                    }
                    std::ptr::copy_nonoverlapping(
                        hint_words.as_ptr().cast::<u8>(),
                        dst.add(hint_offset_words * 4),
                        hint_words.len() * 4,
                    );
                }
            },
        )?;
        Ok(slice)
    }

    /// Like `publish_root_with_hints`, also returning an inline `ImmutableRoot`
    /// for DGC paths (`WORDS <= 90`).
    pub fn publish_root_inline_with_hints<const WORDS: usize>(
        device: &Preparation,
        mut root_words: [u32; WORDS],
        hint_words: &[u32],
        hint_addr_word: usize,
        hint_count_word: usize,
        hint_count: u32,
    ) -> Result<(PhysicalSlice, ImmutableRoot), Error> {
        assert!(cfg!(target_endian = "little"));
        assert!(WORDS <= INLINE_ROOT_WORDS);
        let hint_offset_words = WORDS.next_multiple_of(4);
        let total_words = hint_offset_words
            .checked_add(hint_words.len())
            .ok_or(Error::Invalid("resident publication record size"))?;
        let len = total_words
            .checked_mul(4)
            .ok_or(Error::Invalid("resident publication record size"))?;
        bounds(len)?;
        let hint_offset_bytes = (hint_offset_words * 4) as u64;
        let mut patched_root = root_words;
        let (root, _) = storage::publish_with_address(
            &device.0.publications,
            device.context(),
            len,
            |bda, dst| {
                let hint_bda = bda + hint_offset_bytes;
                root_words[hint_addr_word] = hint_bda as u32;
                root_words[hint_addr_word + 1] = (hint_bda >> 32) as u32;
                root_words[hint_count_word] = hint_count;
                patched_root = root_words;
                unsafe {
                    std::ptr::copy_nonoverlapping(root_words.as_ptr().cast::<u8>(), dst, WORDS * 4);
                    let pad = (hint_offset_words - WORDS) * 4;
                    if pad != 0 {
                        std::ptr::write_bytes(dst.add(WORDS * 4), 0, pad);
                    }
                    std::ptr::copy_nonoverlapping(
                        hint_words.as_ptr().cast::<u8>(),
                        dst.add(hint_offset_words * 4),
                        hint_words.len() * 4,
                    );
                }
            },
        )?;
        let mut inline = [0u32; INLINE_ROOT_WORDS];
        inline[..WORDS].copy_from_slice(&patched_root);
        let receipt = ImmutableRoot {
            source_address: root.address(),
            words: RootWords::Inline(inline),
            len: WORDS * 4,
        };
        Ok((root, receipt))
    }
}

fn bounds(len: usize) -> Result<(), Error> {
    if len == 0 || !len.is_multiple_of(4) || len > u32::MAX as usize {
        Err(Error::Invalid("resident publication bounds"))
    } else {
        Ok(())
    }
}

/// Zero `0..len` in an L1 stack buffer (heap fallback > 4 KiB), let `fill` stamp
/// nonzero words in L1 RAM, then stream the whole `len` bytes with one WC memcpy.
fn publish_assembled(
    device: &Preparation,
    len: usize,
    fill: impl FnOnce(&mut [u8]),
) -> Result<(PhysicalSlice, &'static str), Error> {
    if len <= STACK_SCRATCH_BYTES {
        let mut stack = [MaybeUninit::<u8>::uninit(); STACK_SCRATCH_BYTES];
        let buf = unsafe {
            let ptr = stack.as_mut_ptr().cast::<u8>();
            std::ptr::write_bytes(ptr, 0, len);
            std::slice::from_raw_parts_mut(ptr, len)
        };
        fill(buf);
        storage::publish(&device.0.publications, device.context(), len, |dst| {
            unsafe { std::ptr::copy_nonoverlapping(buf.as_ptr(), dst, len) };
        })
    } else {
        let mut scratch = vec![0u8; len];
        fill(&mut scratch);
        storage::publish(&device.0.publications, device.context(), len, |dst| {
            unsafe { std::ptr::copy_nonoverlapping(scratch.as_ptr(), dst, len) };
        })
    }
}

fn sparse_trace(probe: Option<u64>, kind: &str, slice: &PhysicalSlice, written: u64) {
    if let Some(value) = probe {
        platform::frame_trace::event(
            "nvn_sparse_bank",
            format_args!(
                "phase=publication value={value} kind={kind} address={} bytes={} written_bytes={written} initialized_bytes={written}",
                slice.address(),
                slice.size(),
            ),
        );
    }
}
