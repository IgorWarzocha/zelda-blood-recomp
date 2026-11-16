//! Immutable comparison values, independent of CPU ownership and GPU completion.
use super::Error;
use std::collections::HashSet;
use std::ops::{Deref, Range};
use std::sync::{Arc, OnceLock};
mod projection;
pub(super) use projection::Projection;

#[derive(Clone)]
pub(super) struct Comparison(Kind);

#[derive(Clone)]
enum Kind {
    Flat(Arc<Vec<u8>>),
    Segmented(Arc<Segments>),
}

struct Segments {
    len: usize,
    parts: Vec<Part>,
    flat: OnceLock<Arc<Vec<u8>>>,
}

#[derive(Clone)]
struct Part {
    start: usize,
    bytes: Arc<Vec<u8>>,
    offset: usize,
    len: usize,
}

impl From<Arc<Vec<u8>>> for Comparison {
    fn from(bytes: Arc<Vec<u8>>) -> Self {
        Self(Kind::Flat(bytes))
    }
}

impl Default for Comparison {
    fn default() -> Self {
        Arc::new(Vec::new()).into()
    }
}

// Only actual byte consumers flatten a segmented value. GPU transfers use
// len/clone/visit instead, retaining all source offsets without touching bytes.
impl Deref for Comparison {
    type Target = Vec<u8>;
    fn deref(&self) -> &Self::Target {
        self.flat_ref()
    }
}

impl AsRef<Vec<u8>> for Comparison {
    fn as_ref(&self) -> &Vec<u8> {
        self
    }
}

impl Comparison {
    pub(super) fn len(&self) -> usize {
        match &self.0 {
            Kind::Flat(bytes) => bytes.len(),
            Kind::Segmented(value) => value.len,
        }
    }

    fn flat_ref(&self) -> &Arc<Vec<u8>> {
        match &self.0 {
            Kind::Flat(bytes) => bytes,
            Kind::Segmented(value) => value.flat.get_or_init(|| {
                report_materialized(value.len, false);
                flatten(value.len, &value.parts)
            }),
        }
    }

    pub(super) fn flat(&self) -> Arc<Vec<u8>> {
        self.flat_ref().clone()
    }

    pub(super) fn make_mut(&mut self) -> &mut Vec<u8> {
        if matches!(&self.0, Kind::Segmented(_)) {
            self.0 = Kind::Flat(self.flat());
        }
        let Kind::Flat(bytes) = &mut self.0 else {
            unreachable!()
        };
        Arc::make_mut(bytes)
    }

    pub(super) fn same_flat(&self, bytes: &Arc<Vec<u8>>) -> bool {
        match &self.0 {
            Kind::Flat(current) => Arc::ptr_eq(current, bytes),
            Kind::Segmented(value) => value
                .flat
                .get()
                .is_some_and(|current| Arc::ptr_eq(current, bytes)),
        }
    }

    pub(super) fn same(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (Kind::Flat(a), Kind::Flat(b)) => Arc::ptr_eq(a, b),
            (Kind::Segmented(a), Kind::Segmented(b)) => Arc::ptr_eq(a, b),
            (Kind::Flat(a), _) => other.same_flat(a),
            (_, Kind::Flat(b)) => self.same_flat(b),
        }
    }

    /// Visit exact flat source slices. Segments never point at other segments.
    pub(super) fn visit(
        &self,
        range: Range<usize>,
        mut visit: impl FnMut(usize, &Arc<Vec<u8>>, usize, usize) -> Result<(), Error>,
    ) -> Result<(), Error> {
        if range.start > range.end || range.end > self.len() {
            return Err(Error::Argument);
        }
        if range.is_empty() {
            return Ok(());
        }
        match &self.0 {
            Kind::Flat(bytes) => visit(0, bytes, range.start, range.len()),
            Kind::Segmented(value) => {
                if let Some(bytes) = value.flat.get() {
                    return visit(0, bytes, range.start, range.len());
                }
                let first = value
                    .parts
                    .partition_point(|p| p.start + p.len <= range.start);
                for part in value.parts[first..]
                    .iter()
                    .take_while(|p| p.start < range.end)
                {
                    let lo = part.start.max(range.start);
                    let hi = (part.start + part.len).min(range.end);
                    visit(
                        lo - range.start,
                        &part.bytes,
                        part.offset + lo - part.start,
                        hi - lo,
                    )?;
                }
                Ok(())
            }
        }
    }

    pub(super) fn retained_pair(&self, other: &Self) -> u64 {
        let mut owners = HashSet::new();
        let mut bytes = 0u64;
        for value in [self, other] {
            let mut retain = |owner: &Arc<Vec<u8>>| {
                if owners.insert(Arc::as_ptr(owner) as usize) {
                    bytes = bytes.saturating_add(owner.capacity() as u64);
                }
            };
            match &value.0 {
                Kind::Flat(owner) => retain(owner),
                Kind::Segmented(value) => {
                    for part in &value.parts {
                        retain(&part.bytes);
                    }
                    if let Some(flat) = value.flat.get() {
                        retain(flat);
                    }
                }
            }
        }
        bytes
    }

    fn from_parts(len: usize, parts: Vec<Part>) -> Self {
        if let [part] = parts.as_slice()
            && part.start == 0
            && part.offset == 0
            && part.len == len
            && part.len == part.bytes.len()
        {
            return part.bytes.clone().into();
        }
        let mut owners = HashSet::new();
        let retained = parts
            .iter()
            .filter(|p| owners.insert(Arc::as_ptr(&p.bytes) as usize))
            .fold(0usize, |bytes, p| bytes.saturating_add(p.bytes.capacity()));
        // Tiny surviving slices cannot retain unbounded historical images.
        // Compact values only under this visible ownership/metadata bound.
        if parts.len() > 16384 || retained > len.saturating_mul(4).saturating_add(16 << 20) {
            report_materialized(len, true);
            return flatten(len, &parts).into();
        }
        Self(Kind::Segmented(Arc::new(Segments {
            len,
            parts,
            flat: OnceLock::new(),
        })))
    }
}

fn flatten(len: usize, parts: &[Part]) -> Arc<Vec<u8>> {
    let mut bytes = Vec::with_capacity(len);
    for part in parts {
        debug_assert_eq!(bytes.len(), part.start);
        bytes.extend_from_slice(&part.bytes[part.offset..part.offset + part.len]);
    }
    debug_assert_eq!(bytes.len(), len);
    Arc::new(bytes)
}

fn append(parts: &mut Vec<Part>, mut part: Part) {
    part.start = parts.last().map_or(0, |last| last.start + last.len);
    if let Some(last) = parts.last_mut()
        && Arc::ptr_eq(&last.bytes, &part.bytes)
        && last.offset + last.len == part.offset
    {
        last.len += part.len;
    } else {
        parts.push(part);
    }
}

static MATERIALIZED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static COMPACTIONS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn report_materialized(bytes: usize, compacted: bool) {
    use std::sync::atomic::Ordering::Relaxed;
    MATERIALIZED.fetch_add(bytes as u64, Relaxed);
    COMPACTIONS.fetch_add(u64::from(compacted), Relaxed);
}
