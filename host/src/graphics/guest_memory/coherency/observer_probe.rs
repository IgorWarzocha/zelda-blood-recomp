//! Opt-in receipts for actual native faults waiting on the SDK owner.
use super::*;
use std::sync::LazyLock;

static ENABLED: LazyLock<bool> = LazyLock::new(|| {
    std::env::var_os("ZELDA_NVN_FAULT_CUT_PROBE").as_deref() == Some("1".as_ref())
});

const LIMIT: usize = 16;

pub(super) struct Candidate {
    fault: memory::CpuGuardFault,
    writer: Option<u64>,
    ranges: Vec<(Range<u64>, u64)>,
    last: &'static str,
}

impl Authority {
    pub(super) fn probe_fault(&self, fault: memory::CpuGuardFault) {
        if !*ENABLED || !platform::frame_trace::event_enabled("nvn_fault_cut_probe") {
            return;
        }
        let Ok(mut state) = self.lock() else { return };
        if state
            .observer_probes
            .iter()
            .any(|c| c.fault.address == fault.address && c.fault.generation == fault.generation)
        {
            return;
        }
        if state.observer_probes.len() == LIMIT {
            platform::frame_trace::event(
                "nvn_fault_cut_probe",
                format_args!(
                    "phase=capacity page={} generation={} fault_tid={}",
                    fault.address, fault.generation, fault.tid
                ),
            );
            return;
        }
        let page = fault.address..fault.address + PAGE_SIZE;
        let writer = state.versions.at(fault.address).map(|w| w.0.value());
        let ranges: Vec<_> = state
            .raw
            .overlaps(page)
            .map(|(range, owner)| (range, owner.0.serial))
            .collect();
        let fragments = ranges.len();
        let bytes: u64 = ranges
            .iter()
            .map(|(range, _)| range.end - range.start)
            .sum();
        state.observer_probes.push(Candidate {
            fault,
            writer,
            ranges,
            last: "",
        });
        platform::frame_trace::event(
            "nvn_fault_cut_probe",
            format_args!(
                "phase=begin page={} generation={} fault_tid={} writer={writer:?} fragments={fragments} bytes={bytes}",
                fault.address, fault.generation, fault.tid
            ),
        );
    }

    pub(super) fn finish_fault_probe(&self, fault: memory::CpuGuardFault) {
        if !*ENABLED {
            return;
        }
        let Ok(mut state) = self.lock() else { return };
        let before = state.observer_probes.len();
        state
            .observer_probes
            .retain(|c| c.fault.address != fault.address || c.fault.generation != fault.generation);
        if state.observer_probes.len() != before {
            platform::frame_trace::event(
                "nvn_fault_cut_probe",
                format_args!(
                    "phase=admit page={} generation={} fault_tid={}",
                    fault.address, fault.generation, fault.tid
                ),
            );
        }
    }

    pub(super) fn probe_cut(&self, aliases: &residency::Aliases, device: &nvn::Device, batch: u64) {
        if !*ENABLED || !platform::frame_trace::event_enabled("nvn_fault_cut_probe") {
            return;
        }
        let Ok(mut state) = self.lock() else { return };
        let candidates = std::mem::take(&mut state.observer_probes);
        for mut candidate in candidates {
            let fault = candidate.fault;
            let page = fault.address..fault.address + PAGE_SIZE;
            let writer = state.versions.at(fault.address);
            let ranges: Vec<_> = state
                .raw
                .overlaps(page.clone())
                .map(|(range, owner)| (range, owner.0.serial))
                .collect();
            let changed =
                candidate.writer != writer.map(|w| w.0.value()) || candidate.ranges != ranges;
            let mut spans = Vec::new();
            let mut release = None;
            let reason = if state.guards.at(fault.address) != Some(&fault.generation) {
                "generation"
            } else if state.pending_publication_overlap(page.clone()) {
                "pending"
            } else if state
                .images
                .get(&fault.address)
                .is_some_and(|rows| !rows.is_empty())
            {
                "image"
            } else if writer.is_none() {
                "writer"
            } else {
                for (range, owner) in state.raw.overlaps(page) {
                    if !owner.0.is_live() || !owner.0.direct_publication(true) {
                        spans.clear();
                        break;
                    }
                    match owner.0.cpu_slice(range.start, range.end - range.start) {
                        Ok(span) => spans.push(span),
                        Err(_) => {
                            spans.clear();
                            break;
                        }
                    }
                }
                if spans.is_empty() {
                    "mapping"
                } else if !aliases.observes_only_raw(&spans) {
                    "alias"
                } else {
                    release = device
                        .lend_observed_host_raw(&writer.unwrap().0, &spans)
                        .map(|s| s.value());
                    if release.is_some() {
                        "eligible"
                    } else {
                        "release"
                    }
                }
            };
            if candidate.last != reason || reason == "eligible" {
                platform::frame_trace::event(
                    "nvn_fault_cut_probe",
                    format_args!(
                        "phase=cut page={} generation={} fault_tid={} batch={batch} writer={:?} changed={changed} fragments={} bytes={} release={release:?} result={reason}",
                        fault.address,
                        fault.generation,
                        fault.tid,
                        writer.map(|w| w.0.value()),
                        spans.len(),
                        spans.iter().map(nvn::PhysicalSlice::size).sum::<u64>()
                    ),
                );
                candidate.last = reason;
            }
            if reason != "generation" && reason != "eligible" {
                state.observer_probes.push(candidate);
            }
        }
    }
}
