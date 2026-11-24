//! Strict artifact construction and a coverage receipt for declared Rust routes.
mod image;
mod manifest;
mod options;
mod procedures;

use lifter::native::{
    CodeSpace, Continuations, NativeCompiler, NativeUnit, RegionCoverage, SliceSite,
    discover_continuations,
};
use manifest::Manifest;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{BufWriter, Write},
    path::Path,
    process::ExitCode,
};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("native-guest: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let (args, jobs) = options::parse()?;
    let mut serial_permit = Some(jobs.acquire()?);
    let [_, mode, manifest_path, exefs, name, output, selected @ ..] = &args[..] else {
        return Err(
            "usage: native-guest audit|emit|qualify-control|qualify-entries|emit-capture|qualify-capture|replay-slice EXECUTION_JSON EXEFS MODULE OUTPUT_DIRECTORY [--jobs COUNT] [ENTRY_HEX ...]".into(),
        );
    };
    let capture = match (mode.as_str(), selected) {
        ("emit-capture" | "qualify-capture" | "replay-slice", [entry, pc, word]) => {
            Some(SliceSite {
                entry: hex(entry)?,
                pc: hex(pc)?,
                word: hex(word)?.try_into()?,
            })
        }
        ("audit" | "emit" | "qualify-control", []) => None,
        ("qualify-entries", entries) if !entries.is_empty() => None,
        _ => {
            return Err(
                "invalid mode/selector; slice modes require ENTRY_HEX PC_HEX WORD_HEX".into(),
            );
        }
    };
    let selected: BTreeSet<_> = if mode == "qualify-entries" {
        selected
            .iter()
            .map(|pc| hex(pc))
            .collect::<Result<_, _>>()?
    } else {
        BTreeSet::new()
    };
    let input: Manifest = serde_json::from_slice(&fs::read(manifest_path)?)?;
    if input.schema != 1 {
        return Err("unsupported execution manifest schema".into());
    }
    let mut modules = input.modules.iter().filter(|m| &m.name == name);
    let module = modules
        .next()
        .ok_or("module is not declared in execution manifest")?;
    if modules.next().is_some() {
        return Err("duplicate module".into());
    }
    let controls = module.controls(&input)?;
    let image = code_bytes(Path::new(exefs), module, &input)?;
    let space = CodeSpace {
        base: module.base,
        bytes: &image,
    };
    let output = Path::new(output);
    fs::create_dir_all(output)?;
    let partial = mode.starts_with("qualify-");
    let mut compiler = (mode != "audit")
        .then(|| {
            NativeCompiler::for_game(
                name,
                input
                    .modules
                    .iter()
                    .flat_map(|module| module.entries.iter().copied())
                    .collect(),
            )
        })
        .transpose()?;
    let default = Continuations::default();
    if let Some(site) = capture {
        let index = module
            .entries
            .binary_search(&site.entry)
            .map_err(|_| "unknown slice entry")?;
        let (_, end) = module.bounds(index);
        if !(site.entry..end).contains(&site.pc)
            || space.word(site.pc) != Some(site.word)
            || input.image.iter().any(|patch| patch.pc == site.pc)
        {
            return Err("slice selector does not match an original unpatched instruction".into());
        }
        if mode == "replay-slice" {
            let mut compiler = compiler.take().unwrap();
            compiler.compile_slice(
                &space,
                site,
                end,
                controls.get(&site.entry).unwrap_or(&default),
            )?;
            let isa = compiler.isa_receipt();
            fs::write(output.join("slice.isa"), isa)?;
            fs::write(output.join("slice.o"), compiler.finish()?)?;
            return Ok(());
        }
        compiler.as_mut().unwrap().capture_slice(site);
    }
    let procedure_batch = if matches!(mode.as_str(), "emit" | "qualify-entries") {
        procedures::Batch::plan(module, &space, &controls, &input.image, &selected)?
    } else {
        procedures::Batch::default()
    };
    let mut admitted = Vec::new();
    let mut regions = BTreeMap::new();
    let mut rejected = 0;
    let mut instructions = 0;
    let mut failures = BufWriter::new(fs::File::create(
        output.join(format!("{name}.private.rejected")),
    )?);
    for i in 0..module.entries.len() {
        let (entry, end) = module.bounds(i);
        if let Some(count) = procedure_batch.grouped.get(&entry) {
            admitted.push((entry, end));
            instructions += count;
            continue;
        }
        let control = controls.get(&entry).unwrap_or(&default);
        let result = if let Some(compiler) = &mut compiler {
            compiler
                .admit_region(
                    &space,
                    entry,
                    end,
                    control,
                    !controls.contains_key(&entry),
                    !partial,
                )
                .map(|region| {
                    let count = region.instruction_count();
                    regions.insert(entry, region);
                    count
                })
        } else {
            discover_continuations(&space, entry, end, control).map(|insns| insns.len())
        };
        match result {
            Ok(count) => {
                admitted.push((entry, end));
                instructions += count;
            }
            Err(err) => {
                rejected += 1;
                writeln!(failures, "{entry:x} {err}")?;
            }
        }
    }
    failures.flush()?;
    let summary = format!(
        "{name} declared={} admitted={} native_region_instructions={instructions} \
         rejected={rejected} control_owners={}\n",
        module.entries.len(),
        admitted.len(),
        controls.len(),
    );
    fs::write(output.join(format!("{name}.summary")), &summary)?;
    print!("{summary}");
    if mode == "audit" {
        return Ok(());
    }
    if !partial && admitted.len() != module.entries.len() {
        return Err(
            "production object withheld: unresolved guest routes (see private receipt)".into(),
        );
    }
    if mode == "qualify-control" {
        admitted.retain(|(entry, _)| controls.contains_key(entry));
    } else if mode == "qualify-capture" {
        admitted.retain(|(entry, _)| *entry == capture.unwrap().entry);
        if admitted.len() != 1 {
            return Err("qualification did not admit the selected owner".into());
        }
    } else if mode == "qualify-entries" {
        admitted.retain(|(entry, _)| selected.contains(entry));
        if admitted.len() != selected.len() {
            return Err("qualification includes an unknown or rejected original entry".into());
        }
    }
    let stem = if partial {
        format!("{name}.{}-private", mode.trim_start_matches("qualify-"))
    } else {
        name.clone()
    };
    let mut compiler = compiler.expect("emit and qualification have a native compiler");
    compiler.close_game_summaries()?;
    let isa = compiler.isa_receipt();
    let mut coverage = RegionCoverage::default();
    let mut sources = BufWriter::new(fs::File::create(
        output.join(format!("{stem}.native-pcmap.pending")),
    )?);
    sources.write_all(b"ZCLIFPC\x01")?;
    let timer = std::time::Instant::now();
    if capture.is_some() {
        for &(entry, _) in &admitted {
            coverage.add(compiler.compile_admitted(&regions[&entry])?);
            for range in compiler.last_source_map() {
                sources.write_all(&entry.to_le_bytes())?;
                sources.write_all(&range.start.to_le_bytes())?;
                sources.write_all(&range.end.to_le_bytes())?;
                sources.write_all(&range.guest_pc.to_le_bytes())?;
            }
        }
    } else {
        let units: Vec<_> = admitted
            .iter()
            .filter_map(|(entry, _)| {
                if let Some(procedure) = procedure_batch.roots.get(entry) {
                    Some(NativeUnit::Procedure(procedure))
                } else if procedure_batch.grouped.contains_key(entry) {
                    None
                } else {
                    Some(NativeUnit::Region(&regions[entry]))
                }
            })
            .collect();
        println!(
            "native_emit_workers={} units={}",
            jobs.count().min(units.len()),
            units.len()
        );
        drop(serial_permit.take());
        compiler.emit_parallel(&units, &jobs, |emitted| {
            coverage.add(emitted.coverage);
            for range in emitted.source_map {
                sources
                    .write_all(&emitted.entry.to_le_bytes())
                    .map_err(|e| e.to_string())?;
                sources
                    .write_all(&range.start.to_le_bytes())
                    .map_err(|e| e.to_string())?;
                sources
                    .write_all(&range.end.to_le_bytes())
                    .map_err(|e| e.to_string())?;
                sources
                    .write_all(&range.guest_pc.to_le_bytes())
                    .map_err(|e| e.to_string())?;
            }
            Ok(())
        })?;
        serial_permit = Some(jobs.acquire()?);
    }
    println!("native_emit_wall_ns={}", timer.elapsed().as_nanos());
    if partial {
        println!("qualified_emit_wall_ns={}", timer.elapsed().as_nanos());
    }
    sources.flush()?;
    let mut thunks = BufWriter::new(fs::File::create(
        output.join(format!("{stem}.thunk-sites")),
    )?);
    for (entry, site, target) in compiler.indirect_thunk_sites() {
        writeln!(thunks, "{entry:x} {site:x} {target:x}")?;
    }
    thunks.flush()?;
    let object = output.join(format!("{stem}.o"));
    fs::write(object.with_extension("pending"), compiler.finish()?)?;
    fs::rename(object.with_extension("pending"), &object)?;
    fs::rename(
        output.join(format!("{stem}.native-pcmap.pending")),
        output.join(format!("{stem}.native-pcmap")),
    )?;
    let mut entries = BufWriter::new(fs::File::create(output.join(format!("{stem}.entries")))?);
    for (pc, _) in &admitted {
        writeln!(entries, "f_{pc:x}")?;
    }
    entries.flush()?;
    fs::write(
        output.join(format!("{stem}.isa")),
        format!("requested=x86-64-v3\n{isa}"),
    )?;
    println!("compiled {stem}: entries={} {coverage:?}", admitted.len());
    drop(serial_permit);
    Ok(())
}

fn hex(s: &str) -> Result<u64, std::num::ParseIntError> {
    u64::from_str_radix(s.trim_start_matches("0x"), 16)
}

fn code_bytes(
    exefs: &Path,
    module: &manifest::Module,
    input: &Manifest,
) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    Ok(image::load(
        &fs::read(exefs.join(&module.name))?,
        module.base,
        module.text,
        &module.sha256,
        &module.patched_text_sha256,
        &input.image,
    )?)
}
