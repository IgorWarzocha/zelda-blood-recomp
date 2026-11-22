//! Compatibility checks against original committed or pending CPU backing.
use super::*;

impl State {
    pub(super) fn check_planes<'a>(
        &self,
        reads: impl Iterator<Item = (&'a Arc<Pool>, &'a Range<u64>)>,
        writes: &'a [CpuSpan],
        images: &ImageWrites,
    ) -> Result<(), BootFault> {
        check(
            &self.raw,
            &self.images,
            Some(&self.versions),
            reads,
            writes,
            images,
        )
    }
}

pub(super) fn check<'a>(
    raw: &residency::Intervals<Backing>,
    prior_images: &ImageWrites,
    versions: Option<&residency::Intervals<WriteReceipt>>,
    reads: impl Iterator<Item = (&'a Arc<Pool>, &'a Range<u64>)>,
    writes: &'a [CpuSpan],
    images: &ImageWrites,
) -> Result<(), BootFault> {
    if prior_images.is_empty() && images.is_empty() {
        return Ok(());
    }
    for (pool, range) in reads.chain(writes.iter().map(|write| (&write.pool, &write.range))) {
        let pages = (range.start & !(PAGE_SIZE - 1))..range.end;
        for (page, prior) in prior_images.range(pages.clone()) {
            reject_overlap(
                "raw/prior-converted-image",
                pool,
                range,
                prior,
                versions.and_then(|v| v.at(*page)).map(|r| r.0.value()),
            )?;
        }
        for (_, active) in images.range(pages) {
            reject_overlap("raw/batch-converted-image", pool, range, active, None)?;
        }
    }
    for (&page, planned) in images {
        let receipt = versions.and_then(|v| v.at(page)).map(|r| r.0.value());
        for (span, pool) in raw.overlaps(page..page + PAGE_SIZE) {
            reject_overlap(
                "converted-image/prior-raw",
                &pool.0,
                &span,
                planned,
                receipt,
            )?;
        }
        for (i, a) in planned.iter().enumerate() {
            for b in planned[..i]
                .iter()
                .chain(prior_images.get(&page).into_iter().flatten())
            {
                if a.read.key.surface != b.read.key.surface
                    && let Some(overlap) = image_overlap(&a.parts, &b.parts)
                {
                    return Err(unsupported(
                        "NVN converted texture alias",
                        format!(
                            "exact={overlap:#x?} first={:?} second={:?} prior_receipt={receipt:?}",
                            a.read.key, b.read.key
                        ),
                    ));
                }
            }
        }
    }
    Ok(())
}

fn reject_overlap(
    relation: &str,
    pool: &Pool,
    raw: &Range<u64>,
    images: &[ImagePage],
    receipt: Option<u64>,
) -> Result<(), BootFault> {
    for image in images {
        if let Some(part) = image
            .parts
            .iter()
            .find(|part| part.cpu.start < raw.end && raw.start < part.cpu.end)
        {
            let overlap = raw.start.max(part.cpu.start)..raw.end.min(part.cpu.end);
            return Err(unsupported(
                "NVN physical storage alias",
                format!(
                    "CPU-mapped {relation} exact={overlap:#x?} raw={raw:#x?} pool={} pool_base={:#x} flags={:#x} image={:?} prior_receipt={receipt:?}",
                    pool.serial, pool.address, pool.flags, image.read.key,
                ),
            ));
        }
    }
    Ok(())
}

fn image_overlap(a: &[residency::ImagePart], b: &[residency::ImagePart]) -> Option<Range<u64>> {
    let mut i = 0;
    let mut j = 0;
    while let (Some(x), Some(y)) = (a.get(i), b.get(j)) {
        if x.cpu.end <= y.cpu.start {
            i += 1;
        } else if y.cpu.end <= x.cpu.start {
            j += 1;
        } else {
            return Some(x.cpu.start.max(y.cpu.start)..x.cpu.end.min(y.cpu.end));
        }
    }
    None
}
