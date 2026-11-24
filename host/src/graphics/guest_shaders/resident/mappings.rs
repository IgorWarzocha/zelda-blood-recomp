//! Sparse and multi-row intervals keep every exact piece and vacancy.
//! A dense single-row result can transfer its original geometry to the stage.
use super::*;

pub(super) struct WindowMapping {
    coverage: nvn::BindingCoverage,
    pub holes: Vec<nvn::MapVacancy>,
}

impl WindowMapping {
    pub fn resolve(device: &Device, range: Range) -> Result<Self, BootFault> {
        let mut holes = Vec::new();
        let coverage = device
            .binding_coverage(range.address, range.size, &mut holes)
            .map_err(fault)?;
        Ok(Self { coverage, holes })
    }

    pub fn into_row(self, device: &Device) -> Result<(nvn::BindingRow, PhysicalSlice), Self> {
        let nvn::BindingCoverage::Dense((_, slice)) = &self.coverage else {
            return Err(self);
        };
        let Some(row) = slice.binding_row().filter(|row| row.current(device)) else {
            return Err(self);
        };
        let nvn::BindingCoverage::Dense((_, slice)) = self.coverage else {
            unreachable!()
        };
        Ok((row, slice))
    }

    pub fn pieces(&self) -> impl Iterator<Item = (Range, &PhysicalSlice)> {
        self.coverage.slices().iter().map(|(address, slice)| {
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
        self.coverage
            .slices()
            .iter()
            .all(|(_, slice)| slice.mappings_current())
    }
}
