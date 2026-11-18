//! Read one immutable directory from a single definition-catalogue observation.
use super::Catalog;
use crate::native::{
    Error,
    descriptor_slot::{Key, Registration, Value},
    virtual_pool::Span,
};

impl Catalog<Key, Registration> {
    pub(in crate::native) fn directory(
        &self,
        spans: &[Span],
        previous: Option<(u64, u64)>,
    ) -> Result<(u64, u64, Option<Vec<(u32, Value)>>), Error> {
        let state = self.0.read().expect("NVN definition catalog poisoned");
        if let Some((generation, version)) = previous
            && generation == state.generation
        {
            return Ok((generation, version, None));
        }
        let ranges = super::super::descriptor_slot::ranges(spans)?;
        let version = state.mutations.version(&ranges);
        if previous.is_some_and(|(_, old)| old == version) {
            return Ok((state.generation, version, None));
        }
        let mut out = Vec::new();
        let mut logical = 0u64;
        for (storage, start, end) in ranges {
            let (lo, hi) = (start * 32, end * 32);
            let key = |offset| Key { storage, offset };
            for slot in state.directory.range(key(lo)..key(hi)) {
                if slot.offset.checked_add(32).is_none_or(|limit| limit > hi) {
                    return Err(Error::Unsupported(
                        "native descriptor slot crosses physical mappings".into(),
                    ));
                }
                let byte = logical
                    .checked_add(slot.offset - lo)
                    .ok_or(Error::Argument)?;
                if byte % 32 != 0 {
                    return Err(Error::Argument);
                }
                out.push((
                    u32::try_from(byte / 32).map_err(|_| Error::Argument)?,
                    state.entries[slot].value,
                ));
            }
            logical = logical.checked_add(hi - lo).ok_or(Error::Argument)?;
        }
        Ok((state.generation, version, Some(out)))
    }
}
