//! Private image and entry metadata in; relocatable native object out.
use lifter::native::{CodeSpace, NativeCompiler, RegionCoverage, discover, is_leaf};
use std::{collections::BTreeMap, env, fs, process::ExitCode};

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
    let args: Vec<_> = env::args().collect();
    if args.len() != 8 {
        return Err(
            "usage: native-object IMAGE BASE_HEX SPANS OBJECT ENTRIES REPORT MAX_FUNCTIONS".into(),
        );
    }
    // args includes the executable: six positional paths/numbers plus the cap.
    let image = fs::read(&args[1]).map_err(|e| e.to_string())?;
    let space = CodeSpace {
        base: number(&args[2])?,
        bytes: &image,
    };
    let spans = fs::read_to_string(&args[3]).map_err(|e| e.to_string())?;
    let mut compiler = NativeCompiler::new("zelda-native-regions")?;
    let mut entries = String::new();
    let mut selected = Vec::new();
    let mut coverage = RegionCoverage::default();
    let mut control_regions = 0;
    let mut rejected = BTreeMap::<String, usize>::new();
    let cap: usize = args[7].parse::<usize>().map_err(|e| e.to_string())?;
    if cap == 0 {
        return Err("native function cap must be positive".into());
    }
    for line in spans.lines() {
        if selected.len() == cap {
            break;
        }
        let pair: Vec<_> = line.split_whitespace().collect();
        if pair.len() != 2 {
            return Err("invalid function span".into());
        }
        let (entry, end) = (number(pair[0])?, number(pair[1])?);
        match discover(&space, entry, end, 256) {
            Ok(insns) => selected.push((entry, end, is_leaf(&insns))),
            Err(reason) => {
                *rejected.entry(reason).or_default() += 1;
            }
        }
    }
    if selected.is_empty() {
        return Err("no native-capable guest entries".into());
    }
    // Preserve the selected inventory and its order, but define all proved
    // leaves before callers. No future or weak baseline symbol is trusted.
    for &(entry, _, _) in &selected {
        entries.push_str(&format!("f_{entry:x}\n"));
    }
    for &(entry, end, _) in selected
        .iter()
        .filter(|span| span.2)
        .chain(selected.iter().filter(|span| !span.2))
    {
        // Backend failures are fatal, not silently reclassified as unsupported.
        let region = compiler.compile(&space, entry, end, 256)?;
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
    fs::write(&args[4], compiler.finish()?).map_err(|e| e.to_string())?;
    fs::write(&args[5], entries).map_err(|e| e.to_string())?;
    let report = format!(
        "native-cranelift functions={selected} instructions={} control_regions={control_regions} cap={cap}\nstatic sites={coverage:?}\nbaseline capability rejections={rejected:?}\n",
        coverage.instructions
    );
    fs::write(&args[6], &report).map_err(|e| e.to_string())?;
    print!("{report}");
    Ok(())
}
