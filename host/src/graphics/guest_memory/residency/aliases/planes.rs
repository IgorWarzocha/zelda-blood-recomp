//! One byte-authority owner, with an exact index of unmirrored Image members.
//! Raw consumers need only these producers. Every canonical mutation updates
//! the index at the same owner boundary; holes and pending overlays stay exact.
use super::*;

#[derive(Default)]
pub(super) struct Planes {
    all: Intervals<OwnerPlane>,
    images: Intervals<OwnerPlane>,
}

// Only immutable ledger queries are exposed. All mutations below maintain
// the image membership index; callers cannot mutate the canonical map alone.
impl std::ops::Deref for Planes {
    type Target = Intervals<OwnerPlane>;
    fn deref(&self) -> &Self::Target {
        &self.all
    }
}

impl Planes {
    pub fn set(&mut self, range: Range<u64>, value: OwnerPlane) {
        if matches!(value, OwnerPlane::Image(_)) {
            self.images.set(range.clone(), value.clone());
        } else {
            self.images.remove(range.clone());
        }
        self.all.set(range, value);
    }

    pub fn set_disjoint(
        &mut self,
        ranges: &[Range<u64>],
        value: OwnerPlane,
    ) -> super::super::intervals::Splice {
        if matches!(value, OwnerPlane::Image(_)) {
            self.images.set_disjoint(ranges, value.clone());
        } else {
            self.images.remove_disjoint(ranges);
        }
        self.all.set_disjoint(ranges, value)
    }

    pub fn remove(&mut self, range: Range<u64>) {
        self.images.remove(range.clone());
        self.all.remove(range);
    }

    pub fn commit(&mut self, overlay: Self) {
        self.images.remove_overlaps(&overlay.all);
        self.images.commit(overlay.images);
        self.all.commit(overlay.all);
    }

    /// Preserve the original address order while omitting non-image members.
    /// Pending Raw/CpuSeed/Mirrored writes mask accepted image producers even
    /// though those writes are absent from the image index themselves.
    pub fn visit_images(
        &self,
        overlay: &Self,
        range: Range<u64>,
        mut visit: impl FnMut(Range<u64>, &Image),
    ) {
        let mut pending = overlay.images.overlaps(range.clone()).peekable();
        {
            let mut emit = |part: Range<u64>, owner: &OwnerPlane| {
                while pending
                    .peek()
                    .is_some_and(|(next, _)| next.start < part.start)
                {
                    let (part, owner) = pending.next().unwrap();
                    if let OwnerPlane::Image(image) = owner {
                        visit(part, image);
                    }
                }
                if let OwnerPlane::Image(image) = owner {
                    visit(part, image);
                }
            };
            for (part, owner) in self.images.overlaps(range) {
                let mut at = part.start;
                for (written, _) in overlay.all.overlaps(part.clone()) {
                    if at < written.start {
                        emit(at..written.start, owner);
                    }
                    at = written.end;
                }
                if at < part.end {
                    emit(at..part.end, owner);
                }
            }
        }
        for (part, owner) in pending {
            if let OwnerPlane::Image(image) = owner {
                visit(part, image);
            }
        }
    }
}
