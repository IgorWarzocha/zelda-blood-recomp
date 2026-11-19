//! Resolve a consumer's exact native source union under its physical owner.
use super::*;
use crate::native::DeviceSession;
use crate::native::asynchronous::NativeInputCut;

impl Shadow {
    pub(in crate::native::replay) fn materialize_native_input(
        &self,
        runtime: &DeviceSession,
        span: Span,
        cut: Option<&NativeInputCut>,
        scope: &InputScope,
    ) -> Result<(), Error> {
        let range = self.range(span.offset, span.size)?;
        if self.span.serial != span.serial {
            return Err(Error::Argument);
        }
        let mut state = self.state.lock().map_err(|_| Error::Argument)?;
        if state.faulted {
            return Err(Error::Renderer(vk::Error::Device));
        }
        if state.queued_inputs.covers(scope, &range) {
            return Ok(());
        }
        let mut covered = content::sealed_input_ranges(&mut state, range.clone());
        // Earlier operands may have already selected part of the same input
        // range. They own each protected byte through this scope's tail seal.
        state
            .queued_inputs
            .append_intersections(scope, &range, &mut covered);
        union(&mut covered);
        let mut demand: Vec<_> = publication::uncovered(range.clone(), &covered).collect();
        let mut checked_packet = false;
        if let Some(cut) = cut
            && !demand.is_empty()
        {
            checked_packet = true;
            let wanted: Vec<_> = demand
                .iter()
                .map(|r| r.start as u64..r.end as u64)
                .collect();
            for selected in self.packet_source_ranges_locked(runtime, cut, &wanted, &state)? {
                covered.push(self.range(selected.start, selected.end - selected.start)?);
            }
            union(&mut covered);
            demand.clear();
            demand.extend(publication::uncovered(range, &covered));
        }
        let mut checked_resident = false;
        if !demand.is_empty() {
            checked_resident = true;
            let spans = demand
                .iter()
                .map(|r| {
                    let offset = r.start as u64;
                    Span {
                        offset,
                        size: r.len() as u64,
                        cpu_address: span
                            .cpu_address
                            .map(|address| address + (offset - span.offset)),
                        ..span
                    }
                })
                .collect::<Vec<_>>();
            let resident = self.resident_ranges_locked(runtime, &spans, &state)?;
            // The resident query returned compact demand coordinates. Restore
            // each fragment's original backing offset without filling holes.
            let mut span = 0;
            let mut base = 0;
            for part in resident {
                while part.start >= base + spans.get(span).ok_or(Error::Argument)?.size {
                    base += spans[span].size;
                    span += 1;
                }
                let physical = spans[span];
                if part.end > base + physical.size {
                    return Err(Error::Argument);
                }
                covered.push(
                    self.range(physical.offset + (part.start - base), part.end - part.start)?,
                );
            }
            union(&mut covered);
        }
        // Do not renew any packet/CPU proof. These selected bytes protect
        // this real consumer's prologue only; an unowned hole stays a hole.
        state.queued_inputs.protect(scope, &covered)?;
        observe(checked_packet, checked_resident);
        Ok(())
    }
}

fn observe(packet: bool, resident: bool) {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static OWNERS: AtomicU64 = AtomicU64::new(0);
    static PACKET: AtomicU64 = AtomicU64::new(0);
    static RESIDENT: AtomicU64 = AtomicU64::new(0);
    PACKET.fetch_add(u64::from(packet), Relaxed);
    RESIDENT.fetch_add(u64::from(resident), Relaxed);
    let owners = OWNERS.fetch_add(1, Relaxed) + 1;
    if owners.is_power_of_two() {
        eprintln!(
            "nvn: native owner input materializations={owners} packet_tiers={} resident_tiers={}; one Shadow transaction, exact uncovered ranges only",
            PACKET.load(Relaxed),
            RESIDENT.load(Relaxed),
        );
    }
}
