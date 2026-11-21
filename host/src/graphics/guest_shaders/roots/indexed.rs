//! Expand compiler-proven uniform pointer tables. Captured words nominate
//! live NVN buffers, never substitute for a GPU table load. Unknown selections
//! stay guarded; an unresolved displacement stays inside its candidate object.
use super::*;
use crate::graphics::guest_memory::{PointerHistory, PointerWitness, ReadResources as Resources};
use crate::graphics::guest_shaders::banks::Bank;
type Extent = Option<(i64, i64)>; // inclusive start and exclusive end

pub(in crate::graphics::guest_shaders) fn append(
    analysis: &n::Analysis,
    banks: &Banks,
    source: &n::Source,
    launch: Launch,
    resources: &Resources,
    history: &mut PointerHistory,
    windows: &mut Vec<Window>,
    trace: bool,
) -> Result<Option<Arc<PointerWitness>>, BootFault> {
    let mut tables = BTreeMap::<(u8, u64, u32, u32), BTreeSet<(Vec<i32>, u32, Extent)>>::new();
    let origins = analysis
        .global_roots
        .iter()
        .map(|r| (r.bank, r.byte, u32::MAX, r.access, r.path, &r.extent))
        .chain(
            analysis
                .indexed_global_roots
                .iter()
                .map(|r| (r.bank, r.byte, r.stride, r.access, r.path, &r.extent)),
        );
    for (bank, byte, stride, access, path, shape) in origins {
        let size = match &banks.banks[usize::from(bank)] {
            Bank::Guest(r) if r.address != 0 && r.size <= 65536 => r.size,
            Bank::Bytes(b) if path.depth > 0 => b.len() as u64,
            Bank::Source { len, .. } if path.depth > 0 => *len as u64,
            _ => continue,
        };
        if u64::from(byte) + 8 > size || stride == 0 {
            continue;
        }
        let access = access & (n::ACCESS_READ | n::ACCESS_WRITE);
        if access == 0 {
            continue;
        }
        let hop = &path.offsets[..usize::from(path.depth)];
        let extent = shape.displacement.as_ref().and_then(|d| {
            let (min, max) = if d.terms.is_empty() {
                (d.constant, d.constant)
            } else if let Launch::Compute(groups) = launch {
                let r = d.evaluate(
                    &mut |bank, byte| banks.word(source, launch, bank, byte),
                    groups,
                    analysis.program.local_size,
                )?;
                (r.min, r.max)
            } else {
                return None;
            };
            Some((min, max.checked_add(i64::from(shape.bytes))?))
        });
        tables
            .entry((bank, size, byte, stride))
            .or_default()
            .insert((hop.to_vec(), access, extent));
    }
    if tables.is_empty() {
        return Ok(None);
    }
    let tag = trace.then(|| super::super::startup::hex(source.identity()));
    let mut witness = resources.pointer_witness()?;
    let mut reads = BTreeMap::<(u64, usize), Option<Vec<u8>>>::new();
    let mut word = |address: u64,
                    size: usize,
                    at: usize,
                    witness: &mut PointerWitness|
     -> Result<Option<(u64, bool)>, BootFault> {
        let data = match reads.entry((address, size)) {
            std::collections::btree_map::Entry::Vacant(e) => {
                e.insert(resources.pointer_capture(address, size, witness)?)
            }
            std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
        };
        let fresh = data
            .as_deref()
            .and_then(|d| d.get(at..at + 8))
            .map(|p| u64::from_le_bytes(p.try_into().unwrap()));
        resources.select_pointer(history, address + at as u64, fresh)
    };
    let mut extra = BTreeSet::new();
    for ((bank, size, byte, stride), consumers) in tables {
        for index in (byte as usize..=size as usize - 8).step_by(stride as usize) {
            let value = if let Bank::Guest(range) = banks.banks[usize::from(bank)] {
                word(range.address, size as usize, index, &mut witness)?
            } else {
                let at = index as u32;
                banks
                    .word(source, launch, bank, at)
                    .zip(banks.word(source, launch, bank, at + 4))
                    .map(|(lo, hi)| (u64::from(lo) | (u64::from(hi) << 32), false))
            };
            let Some((first, retained)) = value else {
                continue;
            };
            if first == 0 {
                continue;
            }
            'consumer: for (hops, access, extent) in &consumers {
                let mut ptr = first;
                let mut opaque = retained;
                for &hop in hops {
                    let Some((base, size)) = resources.buffer_owner(ptr, &mut witness)? else {
                        if let Some(tag) = &tag {
                            eprintln!(
                                "nvn.pointer_hop source={tag} bank={bank} byte={index:x} parent={ptr:x} hop={hop} no_sdk_buffer"
                            );
                        }
                        continue 'consumer;
                    };
                    let Some(at) = ptr.checked_add_signed(i64::from(hop)) else {
                        continue 'consumer;
                    };
                    if at < base || at.checked_add(8).is_none_or(|e| e > base + size) {
                        continue 'consumer;
                    }
                    extra.insert((at, 8, n::ACCESS_READ));
                    let value = word(at, 8, 0, &mut witness)?;
                    if let Some(tag) = &tag {
                        eprintln!(
                            "nvn.pointer_hop source={tag} bank={bank} byte={index:x} parent={ptr:x} at={at:x} nominee_and_retained={value:x?}"
                        );
                    }
                    let Some((next, prior)) = value else {
                        continue 'consumer;
                    };
                    opaque |= prior;
                    ptr = next;
                }
                let Some((base, size)) = resources.buffer_owner(ptr, &mut witness)? else {
                    if !hops.is_empty()
                        && let Some(tag) = &tag
                    {
                        eprintln!("nvn.pointer_leaf source={tag} nominee={ptr:x} no_sdk_buffer");
                    }
                    continue;
                };
                let (start, end) = match extent {
                    Some((min, max)) => {
                        let Some((start, end)) = ptr
                            .checked_add_signed(*min)
                            .zip(ptr.checked_add_signed(*max))
                        else {
                            continue;
                        };
                        (start.max(base), end.min(base + size))
                    }
                    None => (base, base + size),
                };
                let permission = if opaque {
                    *access & n::ACCESS_READ
                } else {
                    *access
                };
                if end > start && permission != 0 {
                    extra.insert((start, end - start, permission));
                }
            }
        }
    }
    for (address, size, access) in extra {
        if !windows.iter().any(|w| {
            w.access & access == access
                && w.range.address <= address
                && address + size <= w.range.address.saturating_add(w.range.size)
        }) {
            windows.push(Window {
                range: Range { address, size },
                access,
            });
        }
    }
    Ok(Some(Arc::new(witness)))
}
