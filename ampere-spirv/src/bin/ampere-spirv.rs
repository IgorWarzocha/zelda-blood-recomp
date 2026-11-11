use std::env;
use std::fs;
use std::process::ExitCode;

fn main() -> ExitCode {
    match translate() {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("ampere-spirv: {message}");
            ExitCode::from(1)
        }
    }
}

fn translate() -> Result<(), String> {
    let mut args = env::args_os().skip(1);
    let (Some(control), Some(code), Some(output)) = (args.next(), args.next(), args.next()) else {
        return Err("usage: ampere-spirv <control> <code> <output.spv>".into());
    };
    if args.next().is_some() {
        return Err("usage: ampere-spirv <control> <code> <output.spv>".into());
    }
    let control = fs::read(&control).map_err(|err| format!("read {}: {err}", control.display()))?;
    let code = fs::read(&code).map_err(|err| format!("read {}: {err}", code.display()))?;
    let module = ampere_spirv::translate_vertex(&control, &code).map_err(|err| err.to_string())?;
    fs::write(&output, module).map_err(|err| format!("write {}: {err}", output.display()))
}
