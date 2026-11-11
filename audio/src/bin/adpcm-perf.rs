use std::path::PathBuf;

fn run() -> Result<(), String> {
    let mut args = std::env::args_os().skip(1);
    let path = PathBuf::from(
        args.next()
            .ok_or("usage: adpcm-perf CAPTURE.adpcm|DIRECTORY [REPEATS=1000]")?,
    );
    let repeats = args
        .next()
        .map(|value| {
            value
                .to_str()
                .ok_or("invalid repeat count")?
                .parse::<usize>()
                .map_err(|_| "invalid repeat count")
        })
        .transpose()?
        .unwrap_or(1000);
    if args.next().is_some() {
        return Err("unexpected argument".into());
    }
    let mut paths = if path.is_dir() {
        std::fs::read_dir(&path)
            .map_err(|e| e.to_string())?
            .map(|entry| entry.map(|e| e.path()).map_err(|e| e.to_string()))
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .filter(|p| p.extension().is_some_and(|e| e == "adpcm"))
            .collect::<Vec<_>>()
    } else {
        vec![path]
    };
    paths.sort();
    if paths.is_empty() {
        return Err(
            "no captured real ADPCM ticks; run the game with ZELDA_ADPCM_CAPTURE_DIR first".into(),
        );
    }
    for path in paths {
        audio::benchmark_adpcm_capture(&path, repeats)?;
    }
    Ok(())
}

fn main() -> std::process::ExitCode {
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("adpcm-perf: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}
