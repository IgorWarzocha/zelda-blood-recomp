//! Each exact requested interval owns its current affine pieces and vacancies.
use super::*;

pub(super) struct WindowMapping {
    pub uses: Vec<PhysicalUse>,
    pub holes: Vec<nvn::MapVacancy>,
    guests: Vec<u64>,
}

impl WindowMapping {
    pub fn resolve(device: &Device, range: Range) -> Result<Self, BootFault> {
        let mut holes = Vec::new();
        let (guests, uses) = match device.binding(range.address, range.size) {
            Ok(slice) => (vec![range.address], vec![read(slice)]),
            Err(nvn::Error::Address(_) | nvn::Error::DiscontiguousBinding) => device
                .binding_parts(range.address, range.size, &mut holes)
                .map_err(fault)?
                .into_iter()
                .map(|(guest, slice)| (guest, read(slice)))
                .unzip(),
            Err(error) => return Err(fault(error)),
        };
        Ok(Self {
            uses,
            holes,
            guests,
        })
    }

    pub fn pieces(&self) -> impl Iterator<Item = (Range, &PhysicalSlice)> {
        self.guests.iter().zip(&self.uses).map(|(&address, usage)| {
            (
                Range {
                    address,
                    size: usage.range.size(),
                },
                &usage.range,
            )
        })
    }
}

fn read(range: PhysicalSlice) -> PhysicalUse {
    PhysicalUse {
        range,
        write: false,
    }
}
