//! Cold, opt-in reporting of the existing sampled complete NVN HostCalls.
use super::{RATE, Sum, Totals};
use std::sync::OnceLock;

pub(super) fn snapshot(totals: &Totals) -> Option<Vec<(u64, Sum)>> {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    if !*ENABLED
        .get_or_init(|| std::env::var("ZELDA_CPU_STATS_NVNCALLS").is_ok_and(|value| value == "1"))
    {
        return None;
    }
    Some(
        totals
            .keys
            .iter()
            .filter(|((kind, _), _)| *kind == 0)
            .map(|((_, address), sum)| (*address, *sum))
            .collect(),
    )
}

pub(super) fn report(elapsed_ms: u64, final_report: bool, keys: Option<Vec<(u64, Sum)>>) {
    let Some(keys) = keys else {
        return;
    };
    // The aggregate lock is released before registry lookup or diagnostic I/O.
    // Names and identities come from the same registry as the original report.
    let rows: Vec<_> = crate::active::with_boot(|boot| {
        keys.into_iter()
            .filter_map(|(address, sum)| {
                let name = boot.registry.name_at(host_cb::GuestAddr::new(address))?;
                name.starts_with("nvn").then_some((address, name, sum))
            })
            .collect()
    });
    eprintln!(
        "cpu-cost-nvn: elapsed_ms={elapsed_ms} final={final_report} rate=1/{RATE} keys={} (cumulative existing samples; first-displayed-present60s; complete outer HostCall includes CPU admission, fast/slow dispatch and callback/core overhead; reentrant CPU includes nested guest work; incomplete samples excluded from times; no per-call trace)",
        rows.len()
    );
    for (address, name, sum) in rows {
        eprintln!(
            "cpu-cost-nvn-key: elapsed_ms={elapsed_ms} key={address:#x} name={name} sampled_started={} completed={} incomplete={} cpu_ns={} nonreentrant_cpu_ns={} reentrant_cpu_ns={} wall_ns={} condvar_ns={} nested={} reentrant_samples={} (sampled CPU includes clock observer cost; wall-cpu is offCPU, not necessarily guest parking)",
            sum.started,
            sum.completed,
            sum.started.saturating_sub(sum.completed),
            sum.cpu,
            sum.cpu.saturating_sub(sum.reentrant_cpu),
            sum.reentrant_cpu,
            sum.wall,
            sum.parked,
            sum.nested,
            sum.reentrant_samples
        );
    }
}
