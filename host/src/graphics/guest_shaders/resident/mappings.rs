//! Each exact requested interval owns its current affine pieces and vacancies.
use super::*;

pub(super) struct WindowMapping {
    pieces: Pieces,
    pub holes: Vec<nvn::MapVacancy>,
}

enum Pieces {
    Dense((u64, PhysicalSlice)),
    Sparse(Vec<(u64, PhysicalSlice)>),
}

impl WindowMapping {
    pub fn resolve(device: &Device, range: Range) -> Result<Self, BootFault> {
        let mut holes = Vec::new();
        let pieces = match device.binding(range.address, range.size) {
            Ok(slice) => Pieces::Dense((range.address, slice)),
            Err(nvn::Error::Address(_) | nvn::Error::DiscontiguousBinding) => Pieces::Sparse(
                device
                    .binding_parts(range.address, range.size, &mut holes)
                    .map_err(fault)?,
            ),
            Err(error) => return Err(fault(error)),
        };
        Ok(Self { pieces, holes })
    }

    pub fn pieces(&self) -> impl Iterator<Item = (Range, &PhysicalSlice)> {
        self.slices().iter().map(|(address, slice)| {
            (
                Range {
                    address: *address,
                    size: slice.size(),
                },
                slice,
            )
        })
    }

    pub fn mappings_current(&self) -> bool {
        self.slices()
            .iter()
            .all(|(_, slice)| slice.mappings_current())
    }

    fn slices(&self) -> &[(u64, PhysicalSlice)] {
        match &self.pieces {
            Pieces::Dense(slice) => std::slice::from_ref(slice),
            Pieces::Sparse(slices) => slices,
        }
    }
}
