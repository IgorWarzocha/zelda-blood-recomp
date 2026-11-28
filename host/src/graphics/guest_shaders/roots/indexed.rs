//! Expand compiler-proven uniform pointer tables. Captured words nominate
//! live NVN buffers, never substitute for a GPU table load. Unknown selections
//! stay guarded; an unresolved displacement stays inside its candidate object.
use super::*;
use crate::graphics::guest_memory::{
    PointerHistory, PointerRange, PointerWitness, ReadResources as Resources,
};
use crate::graphics::guest_shaders::banks::Bank;
mod plan;
mod wide_trace;
pub(in crate::graphics::guest_shaders) use plan::{Program, Tables};
type Extent = Option<(i64, i64)>; // inclusive start and exclusive end
type Consumers = Vec<(Arc<[i32]>, u32, Extent)>;

#[derive(Default)]
pub(in crate::graphics::guest_shaders) struct Expansion {
    pub witness: Option<Arc<PointerWitness>>,
    pub windows: Vec<Window>,
}

/// Reuse the exact admitted bytes and their original CPU observation witness.
/// Batched direct rows and guarded chained hops never perform extra reads.
#[derive(Default)]
struct Captures(BTreeMap<(u64, usize), Option<Vec<u8>>>);

impl Captures {
    fn read(
        &mut self,
        resources: &Resources,
        address: u64,
        size: usize,
        witness: &mut PointerWitness,
    ) -> Result<Option<&[u8]>, BootFault> {
        let data = match self.0.entry((address, size)) {
            std::collections::btree_map::Entry::Vacant(e) => {
                e.insert(resources.pointer_capture(address, size, witness)?)
            }
            std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
        };
        Ok(data.as_deref())
    }

    fn word(
        &mut self,
        resources: &Resources,
        history: &mut PointerHistory,
        address: u64,
        size: usize,
        at: usize,
        witness: &mut PointerWitness,
    ) -> Result<Option<(u64, bool)>, BootFault> {
        let fresh = self
            .read(resources, address, size, witness)?
            .and_then(|d| d.get(at..at + 8))
            .map(|p| u64::from_le_bytes(p.try_into().unwrap()));
        resources.select_pointer(history, address + at as u64, fresh)
    }
}

pub(in crate::graphics::guest_shaders) fn append(
    tables: &Tables,
    banks: &Banks,
    source: &n::Source,
    launch: Launch,
    resources: &Resources,
    history: &mut PointerHistory,
    windows: &[Window],
    trace: bool,
) -> Result<Expansion, BootFault> {
    if tables.0.is_empty() {
        return Ok(Expansion::default());
    }
    let tag = trace.then(|| super::super::startup::hex(source.identity()));
    let wide = wide_trace::active();
    let mut witness = resources.pointer_witness()?;
    let mut reads = Captures::default();
    let mut extra = BTreeSet::new();
    for &((bank, size, byte, stride), ref consumers) in &tables.0 {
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
                        consumers,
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
                consumers,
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
            'consumer: for (hops, access, extent) in consumers {
                let mut ptr = first;
                let mut opaque = retained;
                for &hop in hops.iter() {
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
                if let Some(window) = window(ptr, (base, size), opaque, *access, *extent) {
                    extra.insert(window);
                    if wide && !hops.is_empty() && window.1 >= wide_trace::MIN_BYTES {
                        wide_trace::nominate(
                            source.identity(),
                            launch,
                            (bank, index as u32, stride, hops),
                            (first, ptr, base, size),
                            window,
                            *extent,
                            opaque,
                        );
                    }
                }
            }
        }
    }
    let mut added = Vec::new();
    for (address, size, access) in extra {
        if !windows.iter().chain(&added).any(|w| {
            w.access & access == access
                && w.range.address <= address
                && address + size <= w.range.address.saturating_add(w.range.size)
        }) {
            added.push(Window {
                range: Range { address, size },
                access,
            });
        }
    }
    Ok(Expansion {
        witness: Some(Arc::new(witness)),
        windows: added,
    })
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
            if let Some(window) = window(pointer, (base, size), retained, *access, *extent) {
                extra.insert(window);
            }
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
) -> Option<(u64, u64, u32)> {
    let (start, end) = match extent {
        Some((min, max)) => {
            let (start, end) = ptr
                .checked_add_signed(min)
                .zip(ptr.checked_add_signed(max))?;
            (start.max(base), end.min(base + size))
        }
        None => (base, base + size),
    };
    let permission = if retained {
        access & n::ACCESS_READ
    } else {
        access
    };
    (end > start && permission != 0).then(|| (start, end - start, permission))
}
