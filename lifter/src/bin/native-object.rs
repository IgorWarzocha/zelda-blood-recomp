//! Private image and entry metadata in; relocatable native object out.
use lifter::native::{CallGraph, CodeSpace, NativeCompiler, RegionCoverage, discover};
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    process::ExitCode,
};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

fn number(s: &str) -> Result<u64, String> {
    let s = s.trim().strip_prefix("0x").unwrap_or(s.trim());
    u64::from_str_radix(s, 16).map_err(|e| e.to_string())
}

fn run() -> Result<(), String> {
    let mut args: Vec<_> = env::args().collect();
    let mut thunk_sites = None;
    let mut function_sections = false;
    while let Some(option) = args.last().filter(|s| s.starts_with("--")) {
        if option == "--function-sections" && !function_sections {
            function_sections = true;
        } else if let Some(path) = option
            .strip_prefix("--indirect-thunks=")
            .filter(|path| !path.is_empty() && thunk_sites.is_none())
        {
            thunk_sites = Some(path.to_owned());
        } else {
            return Err(format!("invalid native-object option: {option}"));
        }
        args.pop();
    }
    if !matches!(args.len(), 8 | 11) {
        return Err(
            "usage: native-object IMAGE BASE_HEX SPANS OBJECT ENTRIES REPORT MAX_FUNCTIONS [PROFILE_SPANS PROFILE_ENTRIES PROFILE_EXTRA] [--indirect-thunks=SITES] [--function-sections]".into(),
        );
    }
    let image = fs::read(&args[1]).map_err(|e| e.to_string())?;
    let space = CodeSpace {
        base: number(&args[2])?,
        bytes: &image,
    };
    let spans = fs::read_to_string(&args[3]).map_err(|e| e.to_string())?;
    let profile = if args.len() == 11 {
        fs::read_to_string(&args[8]).map_err(|e| e.to_string())?
    } else {
        String::new()
    };
    let mut compiler =
        NativeCompiler::with_function_sections("zelda-native-regions", function_sections)?;
    let mut entries = String::new();
    let mut profile_entries = String::new();
    let mut selected = Vec::new();
    let mut admitted = BTreeSet::new();
    let mut graph = CallGraph::default();
    let mut coverage = RegionCoverage::default();
    let mut control_regions = 0;
    let mut rejected = BTreeMap::<String, usize>::new();
    let positive = |value: &str| {
        value
            .parse::<usize>()
            .ok()
            .filter(|&n| n > 0)
            .ok_or_else(|| "native function cap must be positive".to_string())
    };
    let cap = positive(&args[7])?;
    let extra = args.get(10).map(|s| positive(s)).transpose()?.unwrap_or(0);
    for (source, budget, prioritised) in [(&spans, cap, false), (&profile, extra, true)] {
        let mut remaining = budget;
        let mut attempts = 0;
        for line in source.lines() {
            if remaining == 0 || (prioritised && attempts >= budget.saturating_mul(4)) {
                break;
            }
            let mut fields = line.split_whitespace();
            let entry = number(fields.next().ok_or("missing function entry")?)?;
            let end = number(fields.next().ok_or("missing function end")?)?;
            let limit = match fields.next() {
                None if end.saturating_sub(entry) <= 1024 => 256,
                Some("wide") if end.saturating_sub(entry) <= 4096 => 1024,
                _ => return Err("invalid function span".into()),
            };
            if fields.next().is_some() {
                return Err("invalid function span".into());
            }
            if admitted.contains(&entry) {
                continue;
            }
            attempts += 1;
            match discover(&space, entry, end, limit) {
                Ok(insns) => {
                    graph.insert(entry, &insns);
                    if thunk_sites.is_some() {
                        compiler.consider_indirect_thunk(entry, &insns);
                    }
                    admitted.insert(entry);
                    selected.push((entry, (end, limit)));
                    if prioritised {
                        profile_entries.push_str(&format!("f_{entry:x}\n"));
                    }
                    remaining -= 1;
                }
                Err(reason) => {
                    *rejected.entry(reason).or_default() += 1;
                }
            }
        }
    }
    if selected.is_empty() {
        return Err("no native-capable guest entries".into());
    }
    // Select the unchanged capped inventory first; only definition order
    // changes. A summarized caller sees already-defined strong native cores.
    for &(entry, _) in &selected {
        entries.push_str(&format!("f_{entry:x}\n"));
    }
    let closed = graph.closed_order();
    let summarized: BTreeSet<_> = closed.iter().copied().collect();
    let bounds: BTreeMap<_, _> = selected.iter().copied().collect();
    for entry in closed.into_iter().chain(
        selected
            .iter()
            .map(|span| span.0)
            .filter(|entry| !summarized.contains(entry)),
    ) {
        let (end, limit) = bounds[&entry];
        // Backend failures are fatal, not silently reclassified as unsupported.
        let region = compiler.compile(&space, entry, end, limit)?;
        control_regions += usize::from(
            region.direct_calls
                + region.indirect_calls
                + region.svc_sites
                + region.external_tails
                + region.indirect_tails
                > 0,
        );
        coverage.add(region);
    }
    let selected = selected.len();
    let receipt = thunk_sites.map(|path| {
        let mut sites = String::from("caller_entry guest_bl_pc thunk_entry\n");
        for &(entry, call, thunk) in compiler.indirect_thunk_sites() {
            sites.push_str(&format!("{entry:x} {call:x} {thunk:x}\n"));
        }
        (path, sites)
    });
    fs::write(&args[4], compiler.finish()?).map_err(|e| e.to_string())?;
    if let Some((path, sites)) = receipt {
        fs::write(path, sites).map_err(|e| e.to_string())?;
    }
    fs::write(&args[5], entries).map_err(|e| e.to_string())?;
    if let Some(path) = args.get(9) {
        fs::write(path, &profile_entries).map_err(|e| e.to_string())?;
    }
    let report = format!(
        "native-cranelift functions={selected} instructions={} control_regions={control_regions} cap={cap} profile_extra={extra} profile_selected={}\nstatic sites={coverage:?}\nbaseline capability rejections={rejected:?}\n",
        coverage.instructions,
        profile_entries.lines().count()
    );
    fs::write(&args[6], &report).map_err(|e| e.to_string())?;
    print!("{report}");
    Ok(())
}
