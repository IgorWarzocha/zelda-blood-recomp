//! Offline reproduction of one selected e74dbd5 built-in compute translation.
use std::{env, error::Error, fs, io, path::Path};

use echora_shader::jump_tables::JumpTables;
use echora_shader_abi::{MatrixMode, Options, Parameters, Stage};

fn invalid(reason: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}

fn main() -> Result<(), Box<dyn Error>> {
    let arg = env::args_os()
        .nth(1)
        .ok_or_else(|| invalid("missing input directory"))?;
    let dir = Path::new(&arg);
    let recipe = fs::read_to_string(dir.join("lower.txt"))?;
    let mut fields = recipe.split_whitespace();
    let Some("builtin-compute-v1") = fields.next() else {
        return Err(invalid("selected stage is not supported built-in compute").into());
    };
    let mut word = || -> Result<u32, Box<dyn Error>> {
        Ok(fields
            .next()
            .ok_or_else(|| invalid("missing lowering field"))?
            .parse()?)
    };
    let workgroup = [word()?, word()?, word()?];
    let shared = word()?;
    let local = word()?;
    let matrix = match word()? {
        0 => MatrixMode::Subgroup,
        1 => MatrixMode::Cooperative,
        2 => MatrixMode::Exact,
        3 => MatrixMode::Cooperative32,
        _ => return Err(invalid("matrix mode").into()),
    };
    let subgroup_flow = word()?;
    let denorm32 = word()?;
    let loop_trace = word()?;
    let resolves_jumps = word()?;
    if fields.next().is_some()
        || [subgroup_flow, denorm32, loop_trace, resolves_jumps]
            .iter()
            .any(|&v| v > 1)
    {
        return Err(invalid("unsupported lowering fields").into());
    }
    let traced = env::var_os("ECHORA_LOOP_TRACE").is_some();
    if traced != (loop_trace == 1) {
        return Err(invalid("ECHORA_LOOP_TRACE presence must match the selection").into());
    }
    let program = fs::read(dir.join("code.bin"))?;
    let control = fs::read(dir.join("control.bin"))?;
    let control_word = |at| -> Result<u32, io::Error> {
        let bytes = control
            .get(at..at + 4)
            .ok_or_else(|| invalid("short control"))?;
        Ok(u32::from_le_bytes(bytes.try_into().expect("word extent")))
    };
    if workgroup
        != [
            control_word(0x58)?,
            control_word(0x5c)?,
            control_word(0x60)?,
        ]
        || shared
            != match control_word(0x64)? {
                0 => 0xc000,
                n => n,
            }
        || local != control_word(0x68)?
    {
        return Err(invalid("selected parameters disagree with original control").into());
    }
    let c1 = fs::read(dir.join("c1.bin"))?;
    let uses_jumps = JumpTables::from_compute_program(&program)
        .is_some_and(|tables| tables.resolve(&c1).is_some());
    if uses_jumps != (resolves_jumps == 1) {
        return Err(invalid("selected jump resolution disagrees with bank 1").into());
    }
    let stage = echora_shader::translate_with_bound_images(
        &program,
        &Parameters {
            workgroup_size: Some(workgroup),
            shared_memory_size: Some(shared),
            local_memory_size: Some(local),
            matrix_mode: matrix,
            ..Default::default()
        },
        &Options {
            subgroup_uniform_control_flow: subgroup_flow != 0,
            denorm_flush_32: denorm32 != 0,
            ..Default::default()
        },
        uses_jumps.then_some(c1.as_slice()),
        &[],
        &[],
    )
    .map_err(|report| invalid(&format!("Echora rejected lowering: {report:?}")))?;
    let bytes: Vec<_> = stage
        .spirv
        .iter()
        .flat_map(|word| word.to_le_bytes())
        .collect();
    if stage.stage != Stage::Compute
        || stage.abi_version != echora_shader_abi::ABI_VERSION
        || bytes != fs::read(dir.join("selected.spv"))?
    {
        return Err(invalid("offline product does not match the recorded selected stage").into());
    }
    println!(
        "matched selected built-in compute SPIR-V ({} words)",
        stage.spirv.len()
    );
    Ok(())
}
