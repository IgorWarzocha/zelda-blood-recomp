use super::*;

pub(super) fn resident_uses(
    device: &mut Device,
    by_range: &mut HashMap<Range, usize>,
    uses: &mut Vec<PhysicalUse>,
    range: Range,
    write: bool,
    holes: &mut Vec<nvn::MapVacancy>,
) -> Result<impl Iterator<Item = (Range, usize)> + use<>, BootFault> {
    let mut sparse = Vec::new();
    let dense = match guest_use(device, by_range, uses, range, write) {
        Ok(index) => Some((range, index)),
        Err(nvn::Error::Address(_) | nvn::Error::DiscontiguousBinding) => {
            for (address, slice) in device
                .binding_parts(range.address, range.size, holes)
                .map_err(fault)?
            {
                let part = Range {
                    address,
                    size: slice.size(),
                };
                let index = *by_range.entry(part).or_insert_with(|| {
                    let index = uses.len();
                    uses.push(PhysicalUse {
                        range: slice,
                        write,
                    });
                    index
                });
                uses[index].write |= write;
                sparse.push((part, index));
            }
            None
        }
        Err(e) => return Err(fault(e)),
    };
    Ok(dense.into_iter().chain(sparse))
}

fn guest_use(
    device: &Device,
    by_range: &mut HashMap<Range, usize>,
    uses: &mut Vec<PhysicalUse>,
    range: Range,
    write: bool,
) -> Result<usize, nvn::Error> {
    use std::collections::hash_map::Entry;
    match by_range.entry(range) {
        Entry::Occupied(entry) => {
            let index = *entry.get();
            uses[index].write |= write;
            Ok(index)
        }
        Entry::Vacant(entry) => {
            let index = uses.len();
            let range = device.binding(range.address, range.size)?;
            uses.push(PhysicalUse { range, write });
            entry.insert(index);
            Ok(index)
        }
    }
}
