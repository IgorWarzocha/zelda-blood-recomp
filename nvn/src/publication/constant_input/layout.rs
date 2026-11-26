//! The source compiles writer precedence into ordered byte intervals.
use crate::Error;
use std::sync::Arc;

#[derive(Clone, Copy)]
pub(super) enum Origin {
    Run { index: usize, stride: usize },
    Launch(usize),
    Literal(u32),
}

#[derive(Clone, Copy)]
pub(super) struct Span {
    pub start: usize,
    pub end: usize,
    pub base: usize,
    pub origin: Origin,
}

pub struct Layout {
    pub(super) len: usize,
    pub(super) runs: usize,
    pub(super) spans: Box<[Span]>,
    pub(super) aligned: bool,
    pub sparse: bool,
}

impl Layout {
    /// Each run declares its byte offset, slot count, stride and written width.
    pub fn new(
        len: usize,
        runs: impl Iterator<Item = (usize, usize, usize, usize)>,
        literal: Option<(usize, u32)>,
        launch: &[usize],
    ) -> Result<Arc<Self>, Error> {
        super::super::words::bounds(len)?;
        let mut fields = Vec::new();
        let mut run_count = 0;
        for (index, (at, count, stride, width)) in runs.enumerate() {
            if count > 128 || stride == 0 || !stride.is_multiple_of(4) || width > stride {
                return Err(Error::Invalid("constant binding layout stride"));
            }
            let end = count
                .checked_mul(stride)
                .and_then(|n| at.checked_add(n))
                .filter(|&end| end <= len)
                .ok_or(Error::Invalid("constant binding layout bounds"))?;
            fields.push((
                Span {
                    start: at,
                    end,
                    base: at,
                    origin: Origin::Run { index, stride },
                },
                width,
            ));
            run_count += 1;
        }
        if launch.len() > 6 {
            return Err(Error::Invalid("constant launch layout"));
        }
        for (at, origin) in literal
            .map(|(at, value)| (at, Origin::Literal(value)))
            .into_iter()
            .chain(
                launch
                    .iter()
                    .enumerate()
                    .map(|(i, &at)| (at, Origin::Launch(i))),
            )
        {
            let end = at
                .checked_add(4)
                .filter(|&end| end <= len)
                .ok_or(Error::Invalid("constant driver word bounds"))?;
            fields.push((
                Span {
                    start: at,
                    end,
                    base: at,
                    origin,
                },
                4,
            ));
        }
        let mut spans: Vec<_> = fields.iter().map(|&(span, _)| span).collect();
        spans.sort_unstable_by_key(|span| span.start);
        let disjoint = spans.windows(2).all(|pair| pair[0].end <= pair[1].start);
        if !disjoint {
            spans = overlay(len, &fields);
        }
        let aligned = spans
            .iter()
            .all(|span| (span.start | span.end | span.base).is_multiple_of(4));
        Ok(Arc::new(Self {
            len,
            runs: run_count,
            spans: spans.into(),
            aligned,
            sparse: disjoint && aligned,
        }))
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn retained_bytes(&self) -> usize {
        std::mem::size_of_val(self) + std::mem::size_of_val(self.spans.as_ref())
    }
}

/// Later writers replace exactly their bytes, including explicit zeros. The
/// last four bytes of a buffer slot retain any earlier writer underneath.
fn overlay(len: usize, fields: &[(Span, usize)]) -> Vec<Span> {
    let mut owners = vec![None; len];
    for (index, &(span, width)) in fields.iter().enumerate() {
        let stride = match span.origin {
            Origin::Run { stride, .. } => stride,
            _ => 4,
        };
        for (i, owner) in owners[span.start..span.end].iter_mut().enumerate() {
            if i % stride < width || owner.is_none() {
                *owner = Some(index);
            }
        }
    }
    let mut spans = Vec::new();
    let mut start = 0;
    while start < len {
        let field = owners[start];
        let mut end = start + 1;
        while end < len && owners[end] == field {
            end += 1;
        }
        if let Some(index) = field {
            spans.push(Span {
                start,
                end,
                ..fields[index].0
            });
        }
        start = end;
    }
    spans
}
