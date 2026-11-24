//! Hash only CPU fragments already read by the ordinary capture owner.
use super::*;

pub(in crate::graphics::guest_memory) fn payload(
    source: u64,
    pool: u64,
    start: u64,
    bytes: &[u8],
    stamp: Option<(u64, u64)>,
) {
    if !enabled() || bytes.is_empty() {
        return;
    }
    let Some(end) = start.checked_add(bytes.len() as u64) else {
        return;
    };
    let projections: Vec<_> = WATCHES
        .lock()
        .unwrap()
        .canonical
        .keys()
        .filter_map(|&(owner, watch, lo, hi)| {
            let first = lo.max(start);
            let last = hi.min(end);
            (owner == pool && first < last).then_some((watch, first, last))
        })
        .collect();
    for (watch, first, last) in projections {
        let data = &bytes[(first - start) as usize..(last - start) as usize];
        let hash = data.iter().fold(0xcbf29ce484222325u64, |h, b| {
            (h ^ u64::from(*b)).wrapping_mul(0x100000001b3)
        });
        let mut zeros = Vec::new();
        let mut cursor = 0;
        let mut truncated = false;
        while cursor < data.len() {
            if data[cursor] != 0 {
                cursor += 1;
                continue;
            }
            let begin = cursor;
            while cursor < data.len() && data[cursor] == 0 {
                cursor += 1;
            }
            if cursor - begin >= 4 {
                if zeros.len() == 16 {
                    truncated = true;
                    break;
                }
                zeros.push((begin, cursor - begin));
            }
        }
        emit(
            "cpu-capture",
            format_args!(
                "source={source} watch={watch} pool={pool} cpu={first:#x} bytes={} stamp={stamp:?} fnv64={hash:016x} all_zero={} zero_runs={zeros:?} zero_runs_truncated={}",
                data.len(),
                u8::from(data.iter().all(|b| *b == 0)),
                u8::from(truncated),
            ),
        );
    }
}
