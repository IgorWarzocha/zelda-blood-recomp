//! Expand compiler-proven uniform pointer tables. Captured words nominate
//! live NVN buffers, never substitute for a GPU table load. Unknown selections
//! stay guarded; an unresolved displacement stays inside its candidate object.
use super::*;
use crate::graphics::guest_memory::{
    PointerHistory, PointerRange, PointerWitness, ReadResources as Resources,
};
use crate::graphics::guest_shaders::banks::Bank;
mod captures;
use captures::Captures;
type Extent = Option<(i64, i64)>; // inclusive start and exclusive end
type Consumers = BTreeSet<(Vec<i32>, u32, Extent)>;

pub(in crate::graphics::guest_shaders) fn append(
    analysis: &n::Analysis,
    banks: &Banks,
    source: &n::Source,
    launch: Launch,
    program: &n::ScalarProgram,
    resources: &Resources,
    history: &mut PointerHistory,
    windows: &mut Vec<Window>,
    trace: bool,
) -> Result<Option<Arc<PointerWitness>>, BootFault> {
    let mut tables = BTreeMap::<(u8, u64, u32, u32), Consumers>::new();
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
                let r = d.evaluate_with(|term| {
                    program
                        .evaluator(groups, analysis.program.local_size)
                        .evaluate(term, &mut |bank, byte| {
                            banks.word(source, launch, bank, byte)
                        })
                })?;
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
    let mut reads = Captures::default();
    let mut extra = BTreeSet::new();
    for ((bank, size, byte, stride), consumers) in tables {
        if consumers.iter().all(|(hops, _, _)| hops.is_empty())
            && let Bank::Guest(range) = banks.banks[usize::from(bank)]
        {
            // Keep the exact original byte capture and stamp. A bounded owner
            // visit selects rows in the same history order as the scalar path;
            // all range expansion remains outside GuestDevice. Chained tables
            // retain their interleaved guarded observations below.
            let data = reads.read(resources, range.address, size as usize, &mut witness)?;
            let mut rows = [(0, None); 64];
            let mut count = 0;
            for index in (byte as usize..=size as usize - 8).step_by(stride as usize) {
                let fresh = data
                    .and_then(|data| data.get(index..index + 8))
                    .map(|p| u64::from_le_bytes(p.try_into().unwrap()));
                rows[count] = (range.address + index as u64, fresh);
                count += 1;
                if count == rows.len() {
                    direct(
                        resources,
                        history,
                        &rows,
                        &mut witness,
                        &consumers,
                        &mut extra,
                    )?;
                    count = 0;
                }
            }
            direct(
                resources,
                history,
                &rows[..count],
                &mut witness,
                &consumers,
                &mut extra,
            )?;
            continue;
        }
        for index in (byte as usize..=size as usize - 8).step_by(stride as usize) {
            let value = if let Bank::Guest(range) = banks.banks[usize::from(bank)] {
                reads.word(
                    resources,
                    history,
                    range.address,
                    size as usize,
                    index,
                    &mut witness,
                )?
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
                    let value = reads.word(resources, history, at, 8, 0, &mut witness)?;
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
                window(ptr, (base, size), opaque, *access, *extent, &mut extra);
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

fn direct(
    resources: &Resources,
    history: &mut PointerHistory,
    rows: &[(u64, Option<u64>)],
    witness: &mut PointerWitness,
    consumers: &Consumers,
    extra: &mut BTreeSet<(u64, u64, u32)>,
) -> Result<(), BootFault> {
    if rows.is_empty() {
        return Ok(());
    }
    for PointerRange {
        pointer,
        base,
        size,
        retained,
    } in resources.direct_pointers(history, rows, witness)?
    {
        for (_, access, extent) in consumers {
            window(pointer, (base, size), retained, *access, *extent, extra);
        }
    }
    Ok(())
}

fn window(
    ptr: u64,
    (base, size): (u64, u64),
    retained: bool,
    access: u32,
    extent: Extent,
    extra: &mut BTreeSet<(u64, u64, u32)>,
) {
    let (start, end) = match extent {
        Some((min, max)) => {
            let Some((start, end)) = ptr.checked_add_signed(min).zip(ptr.checked_add_signed(max))
            else {
                return;
            };
            (start.max(base), end.min(base + size))
        }
        None => (base, base + size),
    };
    let permission = if retained {
        access & n::ACCESS_READ
    } else {
        access
    };
    if end > start && permission != 0 {
        extra.insert((start, end - start, permission));
    }
}
