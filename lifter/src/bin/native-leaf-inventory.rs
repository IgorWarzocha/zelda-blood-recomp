//! Inspect retained real native inputs without compiling or executing guest code.
use lifter::native::{CallGraph, CodeSpace, direct_call_targets, discover, is_leaf};
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    process::ExitCode,
};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn number(text: &str) -> Result<u64, String> {
    u64::from_str_radix(text.trim_start_matches("0x"), 16).map_err(|error| error.to_string())
}

fn run() -> Result<(), String> {
    let args: Vec<_> = env::args().collect();
    if args.len() != 7 {
        return Err("usage: native-leaf-inventory IMAGE BASE_HEX SPANS RETAINED_ENTRIES SELECTED_SPANS MAX_REGIONS".into());
    }
    let limit: usize = args[6]
        .parse::<usize>()
        .map_err(|error| error.to_string())?;
    if !(2..=256).contains(&limit) {
        return Err("whole-region sample limit must be 2..256".into());
    }
    let image = fs::read(&args[1]).map_err(|error| error.to_string())?;
    let base = number(&args[2])?;
    let image_end = base
        .checked_add(image.len() as u64)
        .ok_or("image range overflow")?;
    let space = CodeSpace {
        base,
        bytes: &image,
    };
    let spans_text = fs::read_to_string(&args[3]).map_err(|error| error.to_string())?;
    let mut spans = BTreeMap::new();
    let mut order = Vec::new();
    for line in spans_text.lines() {
        let pair: Vec<_> = line.split_whitespace().collect();
        if pair.len() != 2 {
            return Err("invalid original native span".into());
        }
        let (start, end) = (number(pair[0])?, number(pair[1])?);
        if start & 3 != 0 || end & 3 != 0 || !(base <= start && start < end && end <= image_end) {
            return Err("original native span outside image".into());
        }
        if spans.insert(start, (end, line)).is_some() {
            return Err("duplicate original native span".into());
        }
        order.push(start);
    }
    let retained = fs::read_to_string(&args[4]).map_err(|error| error.to_string())?;
    let mut entries = Vec::new();
    let mut expected = BTreeSet::new();
    for symbol in retained.lines() {
        let suffix = symbol
            .strip_prefix("f_")
            .ok_or("invalid retained native symbol")?;
        if suffix.is_empty()
            || !suffix
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        {
            return Err("invalid retained native symbol".into());
        }
        let entry = number(suffix)?;
        if !spans.contains_key(&entry) {
            return Err("retained native entry missing its original span".into());
        }
        if !expected.insert(entry) {
            return Err("duplicate retained native entry".into());
        }
        entries.push(entry);
    }
    if entries.is_empty() {
        return Err("empty retained native inventory".into());
    }
    let mut leaves = BTreeSet::new();
    let mut graph = CallGraph::default();
    let mut calls = BTreeMap::new();
    let mut scanned = 0;
    for entry in order {
        if calls.len() == entries.len() {
            break;
        }
        scanned += 1;
        let Ok(insns) = discover(&space, entry, spans[&entry].0, 256) else {
            continue;
        };
        if !expected.contains(&entry) {
            return Err("current capped native selection differs from retained inventory".into());
        }
        if is_leaf(&insns) {
            leaves.insert(entry);
        }
        graph.insert(entry, &insns);
        calls.insert(entry, direct_call_targets(&insns).collect::<Vec<_>>());
    }
    if calls.len() != entries.len() {
        return Err("retained native entries are no longer supported".into());
    }
    let mut selected = BTreeSet::new();
    let mut called_leaves = BTreeSet::new();
    let mut leaf_sites = 0;
    let mut callers = 0;
    let closed: BTreeSet<_> = graph.closed_order().into_iter().collect();
    let transitive: BTreeSet<_> = closed.difference(&leaves).copied().collect();
    let summary_sites: usize = calls
        .values()
        .flatten()
        .filter(|target| transitive.contains(target))
        .count();
    // Prefer whole real transitive call chains, then fill remaining space
    // with the original leaf pairs. Never crop a body or invent a call site.
    for entry in &entries {
        for target in &calls[entry] {
            if !transitive.contains(target) {
                continue;
            }
            let mut pending = vec![*target];
            let mut chain = BTreeSet::from([*entry]);
            while let Some(callee) = pending.pop() {
                if chain.insert(callee) {
                    pending.extend(&calls[&callee]);
                }
                if chain.union(&selected).count() > limit {
                    break;
                }
            }
            if pending.is_empty() && chain.union(&selected).count() <= limit {
                selected.extend(chain);
            }
        }
    }
    for entry in &entries {
        let mut eligible = false;
        for target in &calls[entry] {
            if !leaves.contains(target) {
                continue;
            }
            leaf_sites += 1;
            eligible = true;
            called_leaves.insert(target);
            let added =
                usize::from(!selected.contains(entry)) + usize::from(!selected.contains(target));
            if selected.len() + added <= limit {
                selected.insert(*entry);
                selected.insert(*target);
            }
        }
        callers += usize::from(eligible);
    }
    // Keep exact original spans and inventory order. No instruction is cropped,
    // reconstructed or inserted, and every sampled caller retains a real leaf.
    let sample: String = entries
        .iter()
        .filter(|entry| selected.contains(entry))
        .map(|entry| format!("{}\n", spans[entry].1))
        .collect();
    fs::write(&args[5], sample).map_err(|error| error.to_string())?;
    let direct_sites: usize = calls.values().map(Vec::len).sum();
    println!(
        "{{\"original_spans_scanned\":{scanned},\"retained_entries\":{},\"revalidated_entries\":{},\"native_leaf_entries\":{},\"direct_call_sites\":{direct_sites},\"direct_leaf_call_sites\":{leaf_sites},\"caller_entries_with_leaf_calls\":{callers},\"called_leaf_entries\":{},\"selected_whole_regions\":{},\"transitive_summary_entries\":{},\"direct_summary_call_sites\":{summary_sites}}}",
        entries.len(),
        calls.len(),
        leaves.len(),
        called_leaves.len(),
        selected.len(),
        transitive.len()
    );
    Ok(())
}
