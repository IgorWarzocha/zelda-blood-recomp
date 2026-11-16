//! Select page values only where the later image layer does not replace them.
use super::super::{Error, ProducerAuthority, Range, Seed, SeedAuthority, State};

pub(super) struct Image<'a> {
    pub seed: &'a Seed,
    pub source: &'a ProducerAuthority,
    pub range: Range<usize>,
}

pub(super) struct Selection<'a> {
    pub images: Vec<Image<'a>>,
    pub pages: Option<Vec<Range<usize>>>,
}

pub(super) fn select<'a>(
    state: &'a State,
    range: &Range<usize>,
    owned: &[Range<usize>],
) -> Result<Selection<'a>, Error> {
    let mut images = Vec::new();
    let mut covered: Vec<Range<usize>> = Vec::new();
    for seed in state.seeded_inputs.images() {
        if seed.range.start >= range.end || range.start >= seed.range.end {
            continue;
        }
        let SeedAuthority::ImageProducer(source) = &seed.authority else {
            return Err(Error::Argument.context("image witness seed authority"));
        };
        let first = owned.partition_point(|part| part.end <= seed.range.start);
        for part in owned[first..]
            .iter()
            .take_while(|part| part.start < seed.range.end)
        {
            let lo = part.start.max(seed.range.start);
            let hi = part.end.min(seed.range.end);
            if lo >= hi {
                continue;
            }
            images.push(Image {
                seed,
                source,
                range: lo..hi,
            });
            // Both the seed layer and writer union are sorted and disjoint.
            if let Some(last) = covered.last_mut().filter(|last| last.end == lo) {
                last.end = hi;
            } else {
                covered.push(lo..hi);
            }
        }
    }
    if covered.is_empty() {
        return Ok(Selection {
            images,
            pages: None,
        });
    }
    // Value overlays cannot hide a missing original producer baseline. The
    // existing lock-local page index proves presence without snapshotting each
    // complete page. Uncovered values retain the ordinary per-page check.
    for part in &covered {
        for missing in state.page_index.complete.gaps(part.clone()) {
            if state.writers.iter().any(|writer| {
                (writer.sealed || writer.submitted)
                    && writer.range.start < missing.end
                    && missing.start < writer.range.end
            }) {
                return Err(Error::Argument.context("sealed producer lost its baseline"));
            }
        }
    }
    let pages: Vec<_> = owned
        .iter()
        .flat_map(|part| super::super::publication::uncovered(part.clone(), &covered))
        .collect();
    report(
        covered.iter().map(Range::len).sum(),
        pages.iter().map(Range::len).sum(),
    );
    Ok(Selection {
        images,
        pages: Some(pages),
    })
}

fn report(overlaid: usize, pages: usize) {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static CALLS: AtomicU64 = AtomicU64::new(0);
    static OVERLAID: AtomicU64 = AtomicU64::new(0);
    static PAGES: AtomicU64 = AtomicU64::new(0);
    OVERLAID.fetch_add(overlaid as u64, Relaxed);
    PAGES.fetch_add(pages as u64, Relaxed);
    let calls = CALLS.fetch_add(1, Relaxed) + 1;
    if calls.is_power_of_two() {
        eprintln!(
            "nvn: transfer witness image-overlay selections={calls} image_overlay_bytes={} remaining_page_value_bytes={}; original baseline presence and distinct E/G retained, superseded page values are not assembled",
            OVERLAID.load(Relaxed),
            PAGES.load(Relaxed),
        );
    }
}
