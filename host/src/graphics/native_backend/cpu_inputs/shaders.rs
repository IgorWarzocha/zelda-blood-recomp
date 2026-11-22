//! Shader installation reads CPU descriptors, controls and code before mutation.
use super::*;

pub(super) fn prepare(cpu: &mut cpu::Cpu, name: &str) -> Result<(), BootFault> {
    if name.starts_with("nvnProgramBuilder") {
        let object = cpu.x[0];
        let writes = [(object, 112)];
        admit_cpu_access(
            cpu,
            &[(object, 112)],
            if name.contains("Set") { &writes } else { &[] },
        )?;
        if name == "nvnProgramBuilderSetShaders" {
            let range = (cpu.x[2], array_bytes(cpu.x[1], 6, 16));
            admit_cpu_ranges(cpu, &[range])?;
        }
        return Ok(());
    }
    let address = cpu.x[0];
    if matches!(name, "nvnProgramInitialize" | "nvnProgramFinalize") {
        return admit_cpu_write_ranges(cpu, &[(address, 0x78)]);
    }
    let (data, extended) = match name {
        "nvnProgramSetShaders" | "nvnProgramSetShadersExt" => {
            let extended = name.ends_with("Ext");
            let bytes = array_bytes(cpu.x[1], 6, if extended { 24 } else { 16 });
            let input = cpu.x[2];
            admit_cpu_access(cpu, &[(input, bytes)], &[(address, 0x78)])?;
            if bytes == 0 {
                return Ok(());
            }
            let Ok(data) = read(input, bytes as usize) else {
                return Ok(());
            };
            (data, extended)
        }
        "nvnProgramInitializeFromBuilder" => {
            let builder = cpu.x[1];
            admit_cpu_access(cpu, &[(builder, 112)], &[(address, 0x78)])?;
            let Ok(data) = read(builder, 112) else {
                return Ok(());
            };
            let count = u32::from_le_bytes(data[4..8].try_into().unwrap()) as usize;
            if &data[..4] != b"2NBP" || count > 6 {
                return Ok(());
            }
            (data[16..16 + count * 16].to_vec(), false)
        }
        _ => return Ok(()),
    };
    for entry in data.chunks_exact(if extended { 24 } else { 16 }) {
        let code = u64::from_le_bytes(entry[..8].try_into().unwrap());
        let control = u64::from_le_bytes(entry[8..16].try_into().unwrap());
        admit_cpu_ranges(cpu, &[(control, 0x48)])?;
        let Ok(head) = read(control, 0x48) else {
            return Ok(());
        };
        if !shader::ampere::is_native(&head) {
            return Ok(());
        }
        let word = |at| u32::from_le_bytes(head[at..at + 4].try_into().unwrap()) as u64;
        let control_bytes = match word(0x30) {
            0 => 0xd8,
            bytes => bytes,
        };
        let code_bytes = word(0x38).max(word(0x44));
        if !(0xb7..=0x10000).contains(&control_bytes) || !(1..=0x400000).contains(&code_bytes) {
            return Ok(());
        }
        admit_cpu_ranges(cpu, &[(control, control_bytes), (code, code_bytes)])?;
    }
    Ok(())
}
