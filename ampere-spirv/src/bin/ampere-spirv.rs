mod inspect;
use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::Path;
use std::process::ExitCode;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("ampere-spirv: {message}");
            ExitCode::from(1)
        }
    }
}

fn run() -> Result<(), String> {
    let mut args = env::args_os().skip(1);
    let Some(first) = args.next() else {
        return Err(
            "usage: ampere-spirv <control> <code> <output.spv> | scan <originals-dir> [--list]"
                .into(),
        );
    };
    if first == "inspect" {
        return inspect::run(args);
    }
    if first == "native" {
        let mut control = args.next();
        let mut cooperative = false;
        let mut vulkan_memory_model = false;
        let mut preserved_float16 = false;
        let mut shader_fma = ampere_spirv::interface::FmaFeatures::default();
        let mut fault_capture = false;
        let mut fault_reporting = false;
        loop {
            match control.as_deref() {
                Some(flag) if flag == "--cooperative-matrix" => cooperative = true,
                Some(flag) if flag == "--vulkan-memory-model" => vulkan_memory_model = true,
                Some(flag) if flag == "--preserved-float16" => preserved_float16 = true,
                Some(flag) if flag == "--shader-fma16" => shader_fma.float16 = true,
                Some(flag) if flag == "--shader-fma32" => shader_fma.float32 = true,
                Some(flag) if flag == "--fault-capture" => fault_capture = true,
                Some(flag) if flag == "--fault-reporting" => fault_reporting = true,
                _ => break,
            }
            control = args.next();
        }
        let (Some(control), Some(code), Some(output)) = (control, args.next(), args.next()) else {
            return Err(
                "usage: ampere-spirv native [--cooperative-matrix] [--vulkan-memory-model] [--preserved-float16] [--shader-fma16] [--shader-fma32] [--fault-capture] [--fault-reporting] <control> <code> <output.spv> [task-control task-code]"
                    .into(),
            );
        };
        let control = fs::read(&control).map_err(|e| e.to_string())?;
        let code = fs::read(&code).map_err(|e| e.to_string())?;
        let task = if let Some(control) = args.next() {
            let code = args.next().ok_or("paired task code required")?;
            Some((
                fs::read(control).map_err(|e| e.to_string())?,
                fs::read(code).map_err(|e| e.to_string())?,
            ))
        } else {
            None
        };
        if args.next().is_some() {
            return Err("unexpected native argument".into());
        }
        let artifact = ampere_spirv::compile(
            &control,
            &code,
            task.as_ref().map(|(c, b)| (c.as_slice(), b.as_slice())),
            &ampere_spirv::interface::Specialization {
                fault_capture,
                fault_reporting,
                cooperative_matrix: cooperative,
                vulkan_memory_model,
                preserved_float16,
                shader_fma,
                subgroup_size: if cooperative { 32 } else { 0 },
                ..Default::default()
            },
        )
        .map_err(|e| e.to_string())?;
        eprintln!(
            "native stage={:?} ABI={} hardware_matrix={} preserved_float16={} shader_fma={:?} control_flow={:?} resource specialization absent: executed image handles fault",
            artifact.stage,
            artifact.abi_version,
            artifact.interface.required_features.cooperative_matrix,
            artifact.interface.required_features.preserved_float16,
            artifact.interface.required_features.shader_fma,
            artifact.interface.control_flow
        );
        let bytes: Vec<_> = artifact
            .spirv
            .iter()
            .flat_map(|w| w.to_le_bytes())
            .collect();
        return fs::write(output, bytes).map_err(|e| e.to_string());
    }
    if first.to_string_lossy() == "scan" {
        let Some(dir) = args.next() else {
            return Err("usage: ampere-spirv scan <originals-dir> [--list]".into());
        };
        let list = args.next().is_some_and(|flag| flag == "--list");
        let failed = scan(Path::new(&dir), list)?;
        if failed > 0 {
            return Err(format!("{failed} programs failed"));
        }
        return Ok(());
    }
    let (Some(code), Some(output)) = (args.next(), args.next()) else {
        return Err("usage: ampere-spirv <control> <code> <output.spv>".into());
    };
    let control =
        fs::read(&first).map_err(|err| format!("read {}: {err}", first.to_string_lossy()))?;
    let code = fs::read(&code).map_err(|err| format!("read {}: {err}", code.to_string_lossy()))?;
    let module = ampere_spirv::translate(&control, &code).map_err(|err| err.to_string())?;
    eprintln!("native ABI: resource specialization absent; executed image handles fault");
    fs::write(&output, module).map_err(|err| format!("write {}: {err}", output.to_string_lossy()))
}

fn reason_key(err: &str) -> String {
    let words: Vec<_> = err.split_whitespace().collect();
    if err.starts_with("unsupported opcode") && words.len() >= 3 {
        return format!("opcode {}", words[2]);
    }
    if err.starts_with("unsupported mode") && words.len() >= 3 {
        return format!("mode {}", words[2]);
    }
    if err.starts_with("attribute") {
        return err.to_string();
    }
    err.to_string()
}

fn scan(dir: &Path, list: bool) -> Result<usize, String> {
    eprintln!(
        "native source scan without runtime resource/stage specialization; not execution validation"
    );
    let mut ok = 0usize;
    let mut fail = 0usize;
    let mut reasons = BTreeMap::<String, usize>::new();
    for entry in fs::read_dir(dir).map_err(|err| err.to_string())? {
        let entry = entry.map_err(|err| err.to_string())?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if !name.ends_with(".source") {
            continue;
        }
        let bytes = fs::read(entry.path()).map_err(|err| err.to_string())?;
        if bytes.len() < 104 || &bytes[..8] != b"TKNOR001" {
            continue;
        }
        let body = &bytes[..bytes.len() - 32];
        let control_len = u64::from_le_bytes(body[40..48].try_into().unwrap()) as usize;
        let code_len = u64::from_le_bytes(body[48..56].try_into().unwrap()) as usize;
        let control = &body[72..72 + control_len];
        let code = &body[72 + control_len..72 + control_len + code_len];
        match ampere_spirv::translate(control, code) {
            Ok(_) => {
                ok += 1;
                if list {
                    println!("ok {name}");
                }
            }
            Err(err) => {
                fail += 1;
                let reason = err.to_string();
                if list {
                    println!("fail {name} {reason}");
                }
                *reasons.entry(reason_key(&reason)).or_default() += 1;
            }
        }
    }
    println!("translated {ok} failed {fail}");
    let mut rows: Vec<_> = reasons.into_iter().collect();
    rows.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
    for (reason, count) in rows.into_iter().take(40) {
        println!("{count:6} {reason}");
    }
    Ok(fail)
}
