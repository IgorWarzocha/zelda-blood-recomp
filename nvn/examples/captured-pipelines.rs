//! Actual retained pipeline workload only; no generated shaders or guest frames.
use std::path::PathBuf;

fn main() -> Result<(), String> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.len() != 4 {
        return Err("usage: captured-pipelines TRANSLATOR PRIVATE_CAPTURE_CACHE PRIVATE_VK_CACHE WORKERS(1..8)".into());
    }
    let workers = args[3]
        .to_str()
        .and_then(|v| v.parse::<usize>().ok())
        .ok_or("workers must be 1..8")?;
    let result = nvn::native::prepare_captured_pipelines(
        &PathBuf::from(&args[0]),
        &PathBuf::from(&args[1]),
        &PathBuf::from(&args[2]),
        workers,
    )
    .map_err(|error| format!("captured preparation failed: {error:?}"))?;
    println!(
        "{{\"workers\":{workers},\"compute\":{},\"graphics\":{},\"identities\":\"{:016x}\",\"total_ms\":{}}}",
        result.compute, result.graphics, result.identities, result.elapsed_ms
    );
    Ok(())
}
