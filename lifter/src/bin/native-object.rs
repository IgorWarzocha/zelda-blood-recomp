//! Private image and entry metadata in; relocatable native object out.
use lifter::native::{CodeSpace, NativeCompiler, discover};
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
            "usage: native-object IMAGE BASE_HEX SPANS OBJECT WRAPS REPORT MAX_FUNCTIONS".into(),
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
    let mut wraps = String::new();
    let mut selected = 0;
    let mut words = 0;
    let mut rejected = BTreeMap::<String, usize>::new();
    let cap: usize = args[7].parse::<usize>().map_err(|e| e.to_string())?;
    if cap == 0 {
        return Err("native function cap must be positive".into());
    }
    for line in spans.lines() {
        if selected == cap {
            break;
        }
        let pair: Vec<_> = line.split_whitespace().collect();
        if pair.len() != 2 {
            return Err("invalid function span".into());
        }
        let (entry, end) = (number(pair[0])?, number(pair[1])?);
        if let Err(reason) = discover(&space, entry, end, 256) {
            *rejected.entry(reason).or_default() += 1;
            continue;
        }
        // Backend failures are fatal, not silently reclassified as unsupported.
        words += compiler.compile(&space, entry, end, 256)?;
        wraps.push_str(&format!("--wrap=f_{entry:x}\n"));
        selected += 1;
    }
    if selected == 0 {
        return Err("no native-capable guest entries".into());
    }
    fs::write(&args[4], compiler.finish()?).map_err(|e| e.to_string())?;
    fs::write(&args[5], wraps).map_err(|e| e.to_string())?;
    let report = format!(
        "native-cranelift functions={selected} instructions={words} cap={cap}\nbaseline capability rejections={rejected:?}\n"
    );
    fs::write(&args[6], &report).map_err(|e| e.to_string())?;
    print!("{report}");
    Ok(())
}
