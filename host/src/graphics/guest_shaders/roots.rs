//! The compiler's guarded global directory includes only currently bound
//! storage and uniform ranges, and additional source-proven range candidates.
use super::*;
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Window {
    pub range: Range,
    pub access: u32,
}

#[derive(Clone, Copy)]
pub(super) struct ResolvedWindow {
    pub range: Range,
    pub physical: u64,
    pub access: u32,
}

/// Constant and span BDAs here come from the already-resolved owners that the
/// command packet keeps alive. Encoding does not lookup guest memory.
pub(super) fn encode_spans(spans: &[ResolvedWindow]) -> Vec<u8> {
    words(spans.iter().flat_map(|window| {
        n::MemorySpan {
            guest: window.range.address,
            physical: window.physical,
            bytes: window.range.size,
            access: window.access,
        }
        .words()
    }))
}

pub(super) fn encode_root(
    constants: [n::ConstantBank; n::CBUF_COUNT],
    memory: (u64, u32),
    image: (u64, u32),
    fault_address: u64,
    driver: super::stages::RootWords,
) -> Vec<u8> {
    words(
        n::RootState {
            flags: driver.flags,
            constants,
            memory_address: memory.0,
            memory_count: memory.1,
            image_address: image.0,
            image_count: image.1,
            fault_address,
            alpha_reference: driver.alpha_reference,
            first_mesh_group: driver.first_mesh_group,
            ..Default::default()
        }
        .words(),
    )
}

pub(super) fn windows(
    analysis: &n::Analysis,
    bindings: &Bindings,
    banks: &Banks,
    source: &n::Source,
    launch: Launch,
) -> Result<Vec<Window>, BootFault> {
    let access = analysis.global_access & (n::ACCESS_READ | n::ACCESS_WRITE);
    if access == 0 {
        return Ok(Vec::new());
    }
    let info = analysis.program;
    let mut windows = Vec::new();
    let mut add = |range: Range, access| {
        if range.address != 0 && range.size != 0 && access != 0 {
            windows.push(Window { range, access });
        }
    };
    for &range in &bindings.ubo[..usize::from(info.driver.uniform_buffers)] {
        add(range, access & n::ACCESS_READ);
    }
    for &range in &bindings.ssbo[..usize::from(info.driver.storage_buffers)] {
        add(range, access);
    }
    // Only expand direct pointers when the immutable bank and full address
    // window are known. A pointer loaded from guest memory is never read here:
    // its producer can still be in this command buffer.
    let mut word = |bank, byte| match launch {
        Launch::ComputeIndirect if bank == 0 && (4..16).contains(&byte) => None,
        _ => banks.word(source, bank, byte),
    };
    let mut extra = Vec::new();
    for root in &analysis.global_roots {
        if root.path.depth != 0 {
            continue;
        }
        let Some(pointer) = word(root.bank, root.byte)
            .zip(
                root.byte
                    .checked_add(4)
                    .and_then(|byte| word(root.bank, byte)),
            )
            .map(|(lo, hi)| u64::from(lo) | u64::from(hi) << 32)
        else {
            continue;
        };
        if pointer == 0 {
            continue;
        }
        let Some(displacement) = root.extent.displacement.as_ref() else {
            continue;
        };
        let extent = if let Launch::Compute(groups) = launch {
            displacement.evaluate(&mut word, groups, info.local_size)
        } else if displacement.terms.is_empty() {
            Some(n::OffsetRange {
                min: displacement.constant,
                max: displacement.constant,
            })
        } else {
            None
        };
        let Some(extent) = extent else { continue };
        let Some((start, end)) = pointer.checked_add_signed(extent.min).zip(
            pointer
                .checked_add_signed(extent.max)
                .and_then(|end| end.checked_add(root.extent.bytes.into())),
        ) else {
            continue;
        };
        if start >= end
            || windows.iter().any(|w| {
                w.range.address <= start
                    && w.range
                        .address
                        .checked_add(w.range.size)
                        .is_some_and(|bound| end <= bound)
                    && w.access & root.access == root.access
            })
        {
            continue;
        }
        extra.push(Window {
            range: Range {
                address: start,
                size: end - start,
            },
            access: root.access & access,
        });
    }
    windows.extend(extra);
    disjoint(windows)
}

/// Partition overlapping bind ranges by exact permissions. The surrounding
/// pool address is not a proof of read or write access for unbound padding.
fn disjoint(windows: Vec<Window>) -> Result<Vec<Window>, BootFault> {
    let mut edges = BTreeMap::<u64, [i32; 2]>::new();
    for Window { range, access } in windows {
        let end = range
            .address
            .checked_add(range.size)
            .ok_or_else(|| fault("NVN native window overflow"))?;
        for (i, bit) in [n::ACCESS_READ, n::ACCESS_WRITE].into_iter().enumerate() {
            if access & bit != 0 {
                edges.entry(range.address).or_default()[i] += 1;
                edges.entry(end).or_default()[i] -= 1;
            }
        }
    }
    let mut windows = Vec::<Window>::new();
    let mut active = [0; 2];
    let mut previous = 0;
    for (address, delta) in edges {
        let access = (if active[0] > 0 { n::ACCESS_READ } else { 0 })
            | (if active[1] > 0 { n::ACCESS_WRITE } else { 0 });
        if access != 0 {
            if let Some(last) = windows
                .last_mut()
                .filter(|w| w.access == access && w.range.address + w.range.size == previous)
            {
                last.range.size = address - last.range.address;
            } else {
                windows.push(Window {
                    range: Range {
                        address: previous,
                        size: address - previous,
                    },
                    access,
                });
            }
        }
        previous = address;
        for i in 0..2 {
            active[i] += delta[i];
        }
    }
    Ok(windows)
}

pub(super) fn words(words: impl IntoIterator<Item = u32>) -> Vec<u8> {
    words.into_iter().flat_map(u32::to_le_bytes).collect()
}
