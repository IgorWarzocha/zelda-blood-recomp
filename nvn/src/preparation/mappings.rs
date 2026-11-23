//! Resolve against the admitted original row owner, or the live index for
//! callers without an admission cut. Every receipt keeps the original Mapping
//! incarnation and the revision captured with that row owner.
use super::Preparation;
use crate::{Error, MapVacancy, PhysicalSlice, allocation::Span, map::Owners};
use std::collections::BTreeMap;

impl Preparation {
    /// Removal and insertion revisions of the original admitted row cut.
    /// A new insertion does not revoke older positive mapping witnesses,
    /// but a later result must not supply rows absent from an earlier cut.
    pub fn mapping_cut(&self) -> (u64, u64) {
        self.1.cut()
    }

    pub fn binding_tail(&self, guest: u64) -> Result<PhysicalSlice, Error> {
        let (row, span, revision) = self.1.tail(guest)?;
        Ok(PhysicalSlice::bound(
            guest,
            span,
            Owners::One(row),
            revision,
        ))
    }

    /// Resident pieces and live vacancy receipts share one mapping cut.
    /// An aperture does not prove the guest will access all resident bytes.
    pub fn binding_parts(
        &self,
        guest: u64,
        size: u64,
        missing: &mut Vec<MapVacancy>,
    ) -> Result<Vec<(u64, PhysicalSlice)>, Error> {
        let (rows, revision) = self.1.covered(guest, size, missing)?;
        Ok(rows
            .into_iter()
            .map(|r| {
                (
                    r.guest,
                    PhysicalSlice::bound(r.guest, r.span, r.owners, revision),
                )
            })
            .collect())
    }

    pub fn binding(&self, guest: u64, size: u64) -> Result<PhysicalSlice, Error> {
        if size != 0 {
            let (row, span, revision) = self.1.tail(guest)?;
            if size <= span.len {
                return Ok(PhysicalSlice::bound(
                    guest,
                    span.slice(0, size),
                    Owners::One(row),
                    revision,
                ));
            }
        }
        let mut used = BTreeMap::new();
        let (spans, revision) = self.1.resolve_at(guest, size, &mut used)?;
        let [span]: [Span; 1] = spans.try_into().map_err(|_| Error::DiscontiguousBinding)?;
        Ok(PhysicalSlice::bound(
            guest,
            span,
            Owners::Run(used.into_values().collect()),
            revision,
        ))
    }
}
