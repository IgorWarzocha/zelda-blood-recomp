//! Worker options are independent of the original mode/entry selectors.
use lifter::native::NativeJobs;

pub fn parse() -> Result<(Vec<String>, NativeJobs), String> {
    let mut args = Vec::new();
    let mut count = None;
    let mut pipe = None;
    let mut input = std::env::args();
    while let Some(arg) = input.next() {
        match arg.as_str() {
            "--jobs" => {
                if count.is_some() {
                    return Err("duplicate --jobs".into());
                }
                count = Some(
                    input
                        .next()
                        .ok_or("--jobs requires a positive count")?
                        .parse::<usize>()
                        .map_err(|e| e.to_string())?,
                );
            }
            "--jobserver-fds" => {
                if pipe.is_some() {
                    return Err("duplicate --jobserver-fds".into());
                }
                let raw = input.next().ok_or(
                    "--jobserver-fds requires CPU_READ,CPU_WRITE,OUTPUT_READ,OUTPUT_WRITE",
                )?;
                pipe = Some(
                    raw.split(',')
                        .map(|fd| fd.parse::<u32>().map_err(|e| e.to_string()))
                        .collect::<Result<Vec<_>, _>>()?
                        .try_into()
                        .map_err(|_| "jobserver requires four descriptors")?,
                );
            }
            _ if arg.starts_with("--") => return Err(format!("unknown option {arg}")),
            _ => args.push(arg),
        }
    }
    let jobs = match pipe {
        Some(descriptors) => NativeJobs::inherited(
            count.ok_or("jobserver requires an explicit --jobs budget")?,
            descriptors,
        )?,
        None => NativeJobs::new(count.unwrap_or_else(NativeJobs::available))?,
    };
    Ok((args, jobs))
}
