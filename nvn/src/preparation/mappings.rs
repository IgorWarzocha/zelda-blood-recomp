//! Resolve against the admitted original row owner, or the live index for
//! callers without an admission cut. Lend the original Mapping incarnations
//! directly; only an actually vacant part needs a new absence receipt.
use super::Preparation;
use crate::{
    Error, MapVacancy, PhysicalSlice,
    map::{Owners, Parts, Resident},
};

pub enum BindingCoverage {
    Dense((u64, PhysicalSlice)),
    Sparse(Vec<(u64, PhysicalSlice)>),
}

impl BindingCoverage {
    pub fn slices(&self) -> &[(u64, PhysicalSlice)] {
        match self {
            Self::Dense(slice) => std::slice::from_ref(slice),
            Self::Sparse(slices) => slices,
        }
    }
}

fn bind(part: Resident) -> (u64, PhysicalSlice) {
    (part.guest, PhysicalSlice::bound(part.span, part.owners))
}

impl Preparation {
    /// Removal and insertion revisions of the original admitted row cut.
    /// A new insertion does not revoke older positive mapping witnesses,
    /// but a later result must not supply rows absent from an earlier cut.
    pub fn mapping_cut(&self) -> (u64, u64) {
        self.1.cut()
    }

    pub fn binding_tail(&self, guest: u64) -> Result<PhysicalSlice, Error> {
        let (row, span) = self.1.tail(guest)?;
        Ok(PhysicalSlice::bound(span, Owners::One(row)))
    }

    /// Resident pieces and live vacancy receipts share one mapping cut.
    /// An aperture does not prove the guest will access all resident bytes.
    pub fn binding_coverage(
        &self,
        guest: u64,
        size: u64,
        missing: &mut Vec<MapVacancy>,
    ) -> Result<BindingCoverage, Error> {
        Ok(match self.1.covered(guest, size, missing)? {
            Parts::One(part) if part.guest == guest && part.span.len == size => {
                BindingCoverage::Dense(bind(part))
            }
            Parts::One(part) => BindingCoverage::Sparse(vec![bind(part)]),
            Parts::Many(parts) => BindingCoverage::Sparse(parts.into_iter().map(bind).collect()),
            Parts::Empty => BindingCoverage::Sparse(Vec::new()),
        })
    }

    pub fn binding(&self, guest: u64, size: u64) -> Result<PhysicalSlice, Error> {
        self.1.required(guest, size).map(|part| bind(part).1)
    }
}
