//! Direct ReBAR slab publication helpers for immutable shader inputs.
use crate::{Error, PhysicalSlice, Preparation};
mod storage;
pub(crate) use storage::{PhysicalCharge, Registry, Store, release_thread_local};

pub struct DataPublication;

impl DataPublication {
    /// Publish raw bytes directly into a thread-local ReBAR slab and return its slice + BDA.
    #[inline]
    pub fn publish_bytes(device: &Preparation, bytes: &[u8]) -> Result<PhysicalSlice, Error> {
        if bytes.is_empty() || bytes.len() > u32::MAX as usize {
            return Err(Error::Invalid("resident publication bounds"));
        }
        let (slice, _) = storage::publish(
            &device.0.publications,
            device.context(),
            bytes.len(),
            |dst| unsafe {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, bytes.len());
            },
        )?;
        Ok(slice)
    }

    /// Directly publish a `&[u32]` slice to the thread-local ReBAR slab.
    #[inline]
    pub fn publish_words_slice(
        device: &Preparation,
        words: &[u32],
    ) -> Result<PhysicalSlice, Error> {
        assert!(cfg!(target_endian = "little"));
        let len = words
            .len()
            .checked_mul(4)
            .ok_or(Error::Invalid("resident publication record size"))?;
        if len == 0 || len > u32::MAX as usize {
            return Err(Error::Invalid("resident publication bounds"));
        }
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

    /// Publish `root_words` and trailing `hint_words` together in ONE single
    /// ReBAR `PhysicalSlice`, patching the root's hint BDA and count in place.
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
        if len == 0 || len > u32::MAX as usize {
            return Err(Error::Invalid("resident publication bounds"));
        }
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
}
