//! Exact original body and pending producer at a declined device gate.
use super::*;
use crate::{PredicateOperand, allocation::Span, commands::CopyOrigin};
use std::fmt::Write;

const MAX_BODY_OPS: usize = 24;
const MAX_PREFIX_OPS: usize = 4096;

impl Program {
    /// Metadata only. The original CPU continuation still observes the
    /// condition and decides whether this captured body can execute.
    pub fn predicate_decline_diagnostic(
        &self,
        operands: &[PredicateOperand; 2],
        prefix: &[Program],
    ) -> String {
        let mut out = format!("body={:x}", self.lifetime_key().0);
        for (at, op) in self.0.ops().take(MAX_BODY_OPS).enumerate() {
            let kind = super::super::probe::kind(op);
            let _ = write!(out, " op[{at}]={kind}");
            match op {
                Op::Copy { src, dst, origin } => {
                    let _ = write!(
                        out,
                        " origin={} src={} dst={}",
                        CopyOrigin::NAMES[origin.stat_index()],
                        SpanTag(src),
                        SpanTag(dst),
                    );
                    for (next, consumer) in self.0.ops().take(MAX_BODY_OPS).enumerate().skip(at + 1)
                    {
                        if let Op::Launch(launch) = consumer
                            && launch.draw().is_some()
                            && launch
                                .buffer_uses()
                                .iter()
                                .any(|use_| !use_.scope.write && use_.span.overlaps(dst))
                        {
                            let _ = write!(out, " draw_reads[{next}]=true");
                        }
                    }
                }
                Op::Launch(launch) => {
                    let _ = write!(out, " {}", launch.diagnostic());
                }
                _ => {}
            }
        }
        let _ = write!(
            out,
            " body_clipped={}",
            self.native_commands() > MAX_BODY_OPS
        );
        for (i, operand) in operands.iter().enumerate() {
            match operand {
                PredicateOperand::Immediate(value) => {
                    let _ = write!(out, " operand[{i}]=immediate:{value}");
                }
                PredicateOperand::Device(slice) => {
                    let _ = write!(out, " operand[{i}]={}", SpanTag(&slice.span));
                    pending_writer(&mut out, i, &slice.span, prefix);
                }
            }
        }
        out
    }
}

fn pending_writer(out: &mut String, index: usize, target: &Span, prefix: &[Program]) {
    let mut last = None;
    let mut scanned = 0;
    for (source, program) in prefix.iter().enumerate() {
        for (position, op) in program.0.ops().enumerate() {
            if scanned == MAX_PREFIX_OPS {
                let _ = write!(out, " producer[{index}]=prefix-clipped");
                return;
            }
            scanned += 1;
            super::super::buffers::visit(op, |span, scope| {
                if scope.write && span.overlaps(target) {
                    last = Some((source, position, op));
                }
            });
        }
    }
    let Some((source, position, op)) = last else {
        let _ = write!(out, " producer[{index}]=not-in-original-prefix");
        return;
    };
    let kind = super::super::probe::kind(op);
    let _ = write!(out, " producer[{index}]={source}:{position}:{kind}");
    if let Op::SampleReport(counter, report) = op {
        let whole_count = report.dst.offset == target.offset && target.len == 8;
        let _ = write!(
            out,
            " counter={:x} report={} whole_count={whole_count}",
            counter.identity(),
            SpanTag(&report.dst)
        );
    }
}

struct SpanTag<'a>(&'a Span);
impl std::fmt::Display for SpanTag<'_> {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let span = self.0;
        write!(
            out,
            "{:x}+{:x}/{}@{:p}",
            span.buffer.address,
            span.offset,
            span.len,
            Arc::as_ptr(&span.buffer)
        )
    }
}
