//! Dynamic symbol counts from `DT_HASH` or `DT_GNU_HASH`.
//!
//! `DT_HASH` wins when both are present. Its `nchain` is the symbol count.
//! GNU hash walks the highest bucket's chain to one past the last symbol.

use crate::bytes::read_u32;
use crate::error::LoadError;
use crate::record::ModuleName;

pub(crate) fn symbol_count(
    image: &[u8],
    hash: Option<u64>,
    gnu: Option<u64>,
    name: ModuleName,
) -> Result<u64, LoadError> {
    if let Some(hash) = hash {
        let nchain = read_u32(
            image,
            hash.checked_add(4).ok_or(LoadError::Dynamic { name })?,
        )
        .ok_or(LoadError::Dynamic { name })?;
        return Ok(u64::from(nchain));
    }
    gnu_count(image, gnu.ok_or(LoadError::Dynamic { name })?, name)
}

fn gnu_count(image: &[u8], gnu: u64, name: ModuleName) -> Result<u64, LoadError> {
    let nbuckets = u64::from(word(image, gnu, name)?);
    let symoffset = u64::from(word(image, gnu + 4, name)?);
    let bloom = u64::from(word(image, gnu + 8, name)?);
    let bloom_bytes = bloom.checked_mul(8).ok_or(LoadError::Dynamic { name })?;
    let buckets = gnu
        .checked_add(16)
        .and_then(|off| off.checked_add(bloom_bytes))
        .ok_or(LoadError::Dynamic { name })?;
    let bucket_bytes = nbuckets.checked_mul(4).ok_or(LoadError::Dynamic { name })?;
    let chains = buckets
        .checked_add(bucket_bytes)
        .ok_or(LoadError::Dynamic { name })?;
    if chains > image.len() as u64 {
        return Err(LoadError::Dynamic { name });
    }
    let mut last = 0u64;
    for index in 0..nbuckets {
        let value = u64::from(word(image, buckets + index * 4, name)?);
        if value > last {
            last = value;
        }
    }
    if last < symoffset {
        return Ok(symoffset);
    }
    let mut steps = 0u64;
    let step_limit = image.len() as u64 / 4 + 1;
    loop {
        let index = last
            .checked_sub(symoffset)
            .ok_or(LoadError::Dynamic { name })?;
        let off = chains
            .checked_add(index.checked_mul(4).ok_or(LoadError::Dynamic { name })?)
            .ok_or(LoadError::Dynamic { name })?;
        let chain = word(image, off, name)?;
        if chain & 1 == 1 {
            return Ok(last + 1);
        }
        last += 1;
        steps += 1;
        if steps > step_limit {
            return Err(LoadError::Dynamic { name });
        }
    }
}

fn word(image: &[u8], off: u64, name: ModuleName) -> Result<u32, LoadError> {
    read_u32(image, off).ok_or(LoadError::Dynamic { name })
}
