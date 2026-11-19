//! Original values belong to admitted ranges, not unrelated mutation history.
use super::{Error, Range};
use crate::native::range_versions::Versions;
use std::sync::Arc;

const MAX_SEGMENTS: usize = 32;

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) struct Revision {
    serial: u64,
    native: Option<u64>,
    copies: u64,
}

impl Revision {
    fn same(self, other: Self) -> bool {
        // NativeContent is written only with the increasing Visibility epoch,
        // under its lock. Removal makes it absent; recreation needs a newer
        // epoch. Missing/retired state never supplies an unchanged shortcut.
        self.native.is_some() && self == other
    }
}

pub(super) struct Observed<'a> {
    pub(super) native: Versions,
    pub(super) copies: &'a Versions,
    pub(super) revision: Revision,
}

impl<'a> Observed<'a> {
    pub(super) fn new(
        serial: u64,
        native: Option<Versions>,
        copies: &'a Versions,
        copy_clock: u64,
    ) -> Result<Self, Error> {
        // This whole-owner maximum names its latest monotonic mutation. It is
        // never used as an original uniform value for an admitted subrange.
        let epoch = native
            .as_ref()
            .map(|versions| versions.version(0, u64::MAX))
            .transpose()?
            .filter(|&epoch| epoch != 0);
        Ok(Self {
            native: native.unwrap_or_default(),
            copies,
            revision: Revision {
                serial,
                native: epoch,
                copies: copy_clock,
            },
        })
    }
}

#[derive(Clone)]
pub(super) struct Lineage {
    observed: Revision,
    native: Values,
    copies: Values,
}

#[derive(Clone)]
enum Values {
    Uniform(u64),
    Segments(Arc<[(u64, u64, u64)]>),
    Selected(Versions),
}

impl Values {
    fn capture(versions: &Versions, range: &Range<u64>) -> Result<Self, Error> {
        let size = range.end - range.start;
        if let Some(version) = versions.uniform(range.start, size)? {
            return Ok(Self::Uniform(version));
        }
        if let Some(segments) = versions.bounded_segments(range.start, size, MAX_SEGMENTS)? {
            return Ok(Self::Segments(segments.into()));
        }
        // Bound eager work without retaining any branch outside this range.
        Ok(Self::Selected(versions.selected(range.start, size)?))
    }

    fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Uniform(a), Self::Uniform(b)) => a == b,
            (Self::Segments(a), Self::Segments(b)) => Arc::ptr_eq(a, b),
            (Self::Selected(a), Self::Selected(b)) => a.same_snapshot(b),
            _ => false,
        }
    }

    fn each(
        &self,
        range: &Range<u64>,
        mut visit: impl FnMut(u64, u64, u64) -> Result<(), Error>,
    ) -> Result<(), Error> {
        match self {
            Self::Uniform(version) => visit(range.start, range.end - range.start, *version),
            Self::Segments(segments) => {
                let first =
                    segments.partition_point(|&(start, size, _)| start + size <= range.start);
                for &(start, size, version) in segments[first..]
                    .iter()
                    .take_while(|&&(start, _, _)| start < range.end)
                {
                    let lo = start.max(range.start);
                    let hi = (start + size).min(range.end);
                    visit(lo, hi - lo, version)?;
                }
                Ok(())
            }
            Self::Selected(versions) => {
                for (start, size, version) in
                    versions.segments(range.start, range.end - range.start)?
                {
                    visit(start, size, version)?;
                }
                Ok(())
            }
        }
    }

    fn footprint(&self) -> (usize, usize, usize) {
        match self {
            Self::Uniform(_) => (0, 0, 0),
            Self::Segments(segments) => {
                (segments.len(), 0, 32 + std::mem::size_of_val(&**segments))
            }
            Self::Selected(versions) => (0, 1, versions.retained_len()),
        }
    }
}

impl Lineage {
    pub(super) fn capture(current: &Observed<'_>, range: &Range<u64>) -> Result<Self, Error> {
        Ok(Self {
            observed: current.revision,
            native: Values::capture(&current.native, range)?,
            copies: Values::capture(current.copies, range)?,
        })
    }

    pub(super) fn same(&self, other: &Self) -> bool {
        // Different observations cannot be merged under the newer shortcut:
        // its epoch would then falsely certify the older interval too.
        self.observed == other.observed
            && self.native.same(&other.native)
            && self.copies.same(&other.copies)
    }

    pub(super) fn uniform(&self) -> bool {
        matches!(&self.native, Values::Uniform(_)) && matches!(&self.copies, Values::Uniform(_))
    }

    pub(super) fn footprint(&self) -> (usize, usize, usize) {
        let a = self.native.footprint();
        let b = self.copies.footprint();
        (a.0 + b.0, a.1 + b.1, a.2.saturating_add(b.2))
    }

    pub(super) fn covered(
        &self,
        current: &Observed<'_>,
        range: &Range<u64>,
    ) -> Result<bool, Error> {
        if self.observed.same(current.revision) {
            return Ok(true);
        }
        if let (Values::Uniform(native), Values::Uniform(copy)) = (&self.native, &self.copies) {
            let size = range.end - range.start;
            return Ok(current.copies.version(range.start, size)? == *copy
                && current.native.version(range.start, size)? == *native);
        }
        Ok(false)
    }

    // Callers intersect the source interval first. Splits preserve these exact
    // original values, including zero gaps; no rejected proof is refreshed.
    pub(super) fn each_segment(
        &self,
        range: &Range<u64>,
        mut visit: impl FnMut(u64, u64, u64, u64) -> Result<(), Error>,
    ) -> Result<(), Error> {
        self.native.each(range, |offset, size, native| {
            self.copies
                .each(&(offset..offset + size), |start, size, copy| {
                    visit(start, size, native, copy)
                })
        })
    }

    pub(super) fn admit(
        &self,
        current: &Observed<'_>,
        range: Range<u64>,
        admitted: &mut Vec<Range<u64>>,
    ) -> Result<(), Error> {
        if self.observed.same(current.revision) {
            admitted.push(range);
            return Ok(());
        }
        self.each_segment(&range, |start, size, native, copy| {
            if current.copies.version(start, size)? == copy
                && current.native.version(start, size)? == native
            {
                admitted.push(start..start + size);
            }
            Ok(())
        })
    }
}
