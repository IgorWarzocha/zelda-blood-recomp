//! Inspect source facts and optionally bound offsets using captured dispatch geometry.
use std::{env::ArgsOs, fs};

pub(super) fn run(mut args: std::iter::Skip<ArgsOs>) -> Result<(), String> {
    let usage = "usage: ampere-spirv inspect <control> <code> [--dispatch x y z]";
    let (Some(control), Some(code)) = (args.next(), args.next()) else {
        return Err(usage.into());
    };
    let groups = match args.next() {
        None => None,
        Some(flag) if flag == "--dispatch" => {
            let mut groups = [0; 3];
            for group in &mut groups {
                *group = args
                    .next()
                    .and_then(|arg| arg.to_str()?.parse::<u32>().ok())
                    .filter(|&n| n != 0)
                    .ok_or(usage)?;
            }
            Some(groups)
        }
        _ => return Err(usage.into()),
    };
    if args.next().is_some() {
        return Err(usage.into());
    }
    let control = fs::read(control).map_err(|e| e.to_string())?;
    let code = fs::read(code).map_err(|e| e.to_string())?;
    let analysis = ampere_spirv::analyze(&control, &code).map_err(|e| e.to_string())?;
    println!("{analysis:#?}");
    if let Some(groups) = groups {
        println!(
            "dispatch-offset-bounds groups={groups:?} local={:?}; no queued CB scalar bytes supplied, allocation authority not evaluated",
            analysis.program.local_size
        );
        let mut evaluator =
            ampere_spirv::interface::ScalarEvaluator::new(groups, analysis.program.local_size);
        for root in &analysis.indexed_global_roots {
            let bounds = root.extent.displacement.as_ref().and_then(|offset| {
                offset.evaluate_with(|term| evaluator.evaluate(term, &mut |_, _| None))
            });
            println!(
                "consumer=0x{:x} bank={} byte=0x{:x} access={} bytes={} offset={bounds:?}",
                root.instruction, root.bank, root.byte, root.access, root.extent.bytes
            );
        }
    }
    Ok(())
}
