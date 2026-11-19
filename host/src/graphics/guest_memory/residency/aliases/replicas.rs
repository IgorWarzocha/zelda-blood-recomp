use super::*;

#[derive(Clone)]
struct Ready {
    geometry: Weak<AliasGeometry>,
    surface: u64,
    bounds: Range<u64>,
}

/// The image already represents these bytes; this does not grant raw authority.
/// Weak geometry identity cannot be recycled while the entry exists.
#[derive(Clone, Default)]
pub(super) struct Replicas(Arc<Vec<Ready>>);

impl Replicas {
    pub(super) fn has(&self, image: &Image) -> bool {
        self.0.iter().any(|r| {
            r.geometry.as_ptr() == Arc::as_ptr(&image.geometry)
                && r.surface == image.surface.identity()
        })
    }

    pub(super) fn admit(&mut self, image: &Image) {
        if !self.has(image) {
            let entries = Arc::make_mut(&mut self.0);
            if entries.len() == 64 {
                entries.remove(0);
            }
            entries.push(Ready {
                geometry: Arc::downgrade(&image.geometry),
                surface: image.surface.identity(),
                bounds: bounds(image),
            });
        }
    }

    pub(super) fn invalidate(&mut self, range: &Range<u64>, writer: Option<u64>) {
        let stale = |r: &Ready| Some(r.surface) != writer && overlap(&r.bounds, range);
        if self.0.iter().any(stale) {
            Arc::make_mut(&mut self.0).retain(|r| !stale(r));
        }
    }
}

pub(super) fn bounds(image: &Image) -> Range<u64> {
    let r = &image.geometry.ranges;
    r.first().map_or(0, |r| r.start)..r.last().map_or(0, |r| r.end)
}

fn intersects(image: &Image, span: &Range<u64>) -> bool {
    let ranges = &image.geometry.ranges;
    let i = ranges.partition_point(|r| r.end <= span.start);
    ranges.get(i).is_some_and(|r| r.start < span.end)
}

pub(super) fn check_writers(
    raw: &[nvn::PhysicalAccess],
    images: &[Access],
) -> Result<(), BootFault> {
    for (i, access) in images.iter().enumerate().filter(|(_, a)| a.write) {
        let image = &access.image;
        if raw
            .iter()
            .filter(|r| r.write)
            .any(|r| intersects(image, &(r.address..r.address + r.size)))
        {
            return Err(unsupported(
                "NVN alias",
                "one native operation writes both image and raw bytes",
            ));
        }
        for other in images[..i].iter().filter(|a| a.write) {
            if other.image.surface.identity() != image.surface.identity()
                && overlap(&bounds(image), &bounds(&other.image))
                && other
                    .image
                    .geometry
                    .ranges
                    .iter()
                    .any(|r| intersects(image, r))
            {
                return Err(unsupported(
                    "NVN alias",
                    "one native operation writes two image interpretations",
                ));
            }
        }
    }
    Ok(())
}
