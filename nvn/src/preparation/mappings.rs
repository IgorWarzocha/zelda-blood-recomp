//! Resolve against the original synchronized map. Construct the physical
//! receipt under that same lock so a later unmap cannot bless a dead owner
//! with a newer revision.
use super::Preparation;
use crate::{Error, MapVacancy, PhysicalSlice, allocation::Span, map::Owners};
use std::collections::BTreeMap;

impl Preparation {
    pub fn binding_tail(&self, guest: u64) -> Result<PhysicalSlice, Error> {
        let maps = self.0.maps.lock()?;
        let (row, span) = maps.tail(guest)?;
        Ok(PhysicalSlice::bound(
            guest,
            span,
            Owners::One(row),
            maps.revision,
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
        let mut maps = self.0.maps.lock()?;
        let revision = maps.revision;
        Ok(maps
            .covered(guest, size, missing)?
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
        let maps = self.0.maps.lock()?;
        if size != 0 {
            let (row, span) = maps.tail(guest)?;
            if size <= span.len {
                return Ok(PhysicalSlice::bound(
                    guest,
                    span.slice(0, size),
                    Owners::One(row),
                    maps.revision,
                ));
            }
        }
        let mut used = BTreeMap::new();
        let spans = maps.resolve(guest, size, &mut used)?;
        let [span]: [Span; 1] = spans.try_into().map_err(|_| Error::DiscontiguousBinding)?;
        Ok(PhysicalSlice::bound(
            guest,
            span,
            Owners::Run(used.into_values().collect()),
            maps.revision,
        ))
    }
}
