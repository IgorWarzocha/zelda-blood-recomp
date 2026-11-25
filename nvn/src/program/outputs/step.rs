//! One original semantic operation, or a bounded prefix of its exact reduction.
use super::copies::Copy;
use crate::{
    Samples,
    allocation::Span,
    hazards::{Scope, Uses},
    samples::Reduction,
    timestamp,
};
use ash::vk::{AccessFlags2 as A, PipelineStageFlags2 as P};
use std::{ops::Range, sync::Arc};

pub(in crate::program) struct Step {
    pub counter: Option<Samples>,
    pub report: Option<(timestamp::Read, Span)>,
    pub reduction: Option<Arc<Reduction>>,
    pub queries: Range<usize>,
    pub reset: bool,
}

impl Step {
    pub fn query_values(&self) -> usize {
        self.queries.len() + usize::from(self.report.is_some())
    }

    pub fn track(&self, uses: &mut Uses) {
        if let Some(owner) = &self.counter {
            uses.add(
                owner.words(),
                Scope::new(
                    P::COMPUTE_SHADER,
                    A::SHADER_STORAGE_READ | A::SHADER_STORAGE_WRITE,
                    true,
                ),
            );
        }
        if let Some((_, dst)) = &self.report {
            uses.add(
                dst,
                Scope::new(P::COMPUTE_SHADER, A::SHADER_STORAGE_WRITE, true),
            );
        }
    }

    pub fn encode(&self, words: &mut Vec<u64>, pointers: &mut Vec<u64>, copies: &mut Vec<Copy>) {
        let counter = self.counter.as_ref().map_or(0, |owner| {
            let span = owner.words();
            span.buffer.address + span.offset
        });
        let (dst, epoch, tick) = self.report.as_ref().map_or((0, 0, 0), |(read, dst)| {
            copies.push(Copy {
                pool: read.pool,
                slot: read.slot,
                timestamp: true,
                raw: read.raw.clone(),
            });
            (
                dst.buffer.address + dst.offset,
                read.epoch,
                read.raw.buffer.address + read.raw.offset,
            )
        });
        let first = pointers.len();
        if let Some(reduction) = &self.reduction {
            for query in &reduction.queries()[self.queries.clone()] {
                let (pool, slot, raw) = query.result();
                pointers.push(raw.buffer.address + raw.offset);
                copies.push(Copy {
                    pool,
                    slot,
                    timestamp: false,
                    raw,
                });
            }
        }
        let kind = if self.reset {
            0
        } else if self.report.is_some() {
            if self.counter.is_some() { 3 } else { 2 }
        } else {
            1
        };
        words.extend([
            kind,
            counter,
            dst,
            epoch,
            tick,
            first as u64,
            self.queries.len() as u64,
            0,
        ]);
    }
}
