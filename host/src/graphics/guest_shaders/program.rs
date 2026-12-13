use super::*;
use std::sync::atomic::{AtomicU8, Ordering};

#[derive(Default)]
pub(crate) struct Program {
    stages: [Option<Arc<n::Source>>; n::STAGE_COUNT],
    nominated: AtomicU8,
}

impl Program {
    /// Nominate immutable source bytes once, at the first recorded bind of
    /// each installed stage. The optional queue may decline or evict the job;
    /// only the launch consumes the analysis, including any failure.
    pub(in crate::graphics) fn nominate(&self, mask: u8) {
        if mask & !self.nominated.load(Ordering::Relaxed) == 0 {
            return;
        }
        let mut new = mask & !self.nominated.fetch_or(mask, Ordering::Relaxed);
        while new != 0 {
            let stage = new.trailing_zeros() as usize;
            new &= new - 1;
            if let Some(source) = &self.stages[stage] {
                source.queue_analysis();
            }
        }
    }

    pub(crate) fn source(&self, nvn_slot: usize) -> Option<Arc<n::Source>> {
        self.stages.get(nvn_slot)?.clone()
    }
}

const SIZE: usize = 0x78;
const BUILDER_SIZE: usize = 112;
const SHADERS: usize = 6;

fn number(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

fn pointer(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap())
}

fn shader_data(
    call: &Call<'_>,
    address: u64,
    count: usize,
    extended: bool,
) -> Result<Vec<u8>, BootFault> {
    if count == 0 {
        return Ok(Vec::new());
    }
    let stride = if extended { 24 } else { 16 };
    let data = call.read(address, count * stride)?;
    if !extended {
        return Ok(data);
    }
    let mut out = Vec::with_capacity(count * 16);
    for entry in data.chunks_exact(stride) {
        if pointer(entry, 16) != 0 {
            return Err(fault("NVNshaderDataExt: nonzero reserved field"));
        }
        out.extend_from_slice(&entry[..16]);
    }
    Ok(out)
}

fn source(call: &Call<'_>, code: u64, control: u64) -> Result<Arc<n::Source>, BootFault> {
    let head = call.read_array::<0x48>(control)?;
    let invalid = |what: &str| {
        fault(format!(
            "NVN shader {what}, code={code:#x}, control={control:#x}"
        ))
    };
    if !shader::ampere::is_native(&head) {
        return Err(invalid("not original Ampere"));
    }
    let len = match number(&head, 0x30) {
        0 => 0xd8,
        bytes => bytes as usize,
    };
    if !(0xb7..=0x10000).contains(&len) {
        return Err(invalid("control size"));
    }
    let control = call.read(control, len)?;
    let len = number(&control, 0x38).max(number(&control, 0x44)) as usize;
    if !(1..=0x400000).contains(&len) {
        return Err(invalid("code size"));
    }
    let code = call.read(code, len)?;
    Ok(n::Source::shared(&control, &code, None))
}

fn install(
    programs: &SharedPrograms,
    call: &Call<'_>,
    address: u64,
    data: &[u8],
) -> Result<(), BootFault> {
    let mut program = Program::default();
    for entry in data.chunks_exact(16) {
        let source = source(call, pointer(entry, 0), pointer(entry, 8))?;
        let info = source.info().map_err(fault)?;
        banks::validate_layout(info)?;
        let slot = info.stage.nvn_index();
        if program.stages[slot].replace(source).is_some() {
            return Err(fault(format!("duplicate NVN stage {slot}")));
        }
    }
    // Pair against the actual bound task stage at draw time, not the
    // installation-time task: an NVN BindProgram mask may replace it.
    let mut object = [0; SIZE];
    object[..4].copy_from_slice(b"PROG");
    object[4..8].copy_from_slice(&((data.len() / 16) as u32).to_le_bytes());
    object[8..8 + data.len()].copy_from_slice(data);
    call.write(address, &object)?;
    let replaced = {
        let mut map = programs.write().map_err(|_| BootFault::Poisoned {
            what: "NVN programs",
        })?;
        map.insert(address, Arc::new(program))
    };
    drop(replaced);
    Ok(())
}

pub(super) fn invoke(
    programs: &SharedPrograms,
    call: &mut Call<'_>,
    name: &str,
) -> Result<bool, BootFault> {
    let x = call.cpu.x;
    let address = x[0];
    let at = |offset| {
        address
            .checked_add(offset)
            .ok_or_else(|| fault("NVN program address"))
    };
    let count = || usize::try_from(x[1] as i32).ok().filter(|n| *n <= SHADERS);
    match name {
        "nvnProgramInitialize" => {
            install(programs, call, address, &[])?;
            call.cpu.x[0] = 1;
        }
        "nvnProgramFinalize" => {
            call.write(address, &[0; SIZE])?;
            let removed = {
                let mut map = programs.write().map_err(|_| BootFault::Poisoned {
                    what: "NVN programs",
                })?;
                map.remove(&address)
            };
            drop(removed);
        }
        "nvnProgramSetShaders" | "nvnProgramSetShadersExt" => {
            let Some(count) = count().filter(|n| *n == 0 || x[2] != 0) else {
                call.cpu.x[0] = 0;
                return Ok(true);
            };
            lookup_program(programs, address)?;
            let data = shader_data(call, x[2], count, name.ends_with("Ext"))?;
            install(programs, call, address, &data)?;
            call.cpu.x[0] = 1;
        }
        "nvnProgramBuilderSetDefaults" => {
            let head = call.read_array::<16>(address)?;
            let mut bytes = [0; BUILDER_SIZE];
            bytes[..4].copy_from_slice(b"2NBP");
            if &head[..4] == b"2NBP" {
                bytes[8..16].copy_from_slice(&head[8..16]);
            }
            call.write(address, &bytes)?;
        }
        "nvnProgramBuilderSetDevice" => call.write(at(8)?, &x[1].to_le_bytes())?,
        "nvnProgramBuilderGetDevice" => {
            call.cpu.x[0] = pointer(&call.read_array::<16>(address)?, 8)
        }
        "nvnProgramBuilderSetShaders" => {
            let count = count().ok_or_else(|| fault("NVN program builder shader count"))?;
            let data = shader_data(call, x[2], count, false)?;
            call.write(at(16)?, &data)?;
            call.write(at(4)?, &(count as u32).to_le_bytes())?;
        }
        "nvnProgramBuilderGetShaderCount" => {
            call.cpu.x[0] = u64::from(number(&call.read_array::<8>(address)?, 4));
        }
        "nvnProgramInitializeFromBuilder" => {
            let builder = call.read_array::<BUILDER_SIZE>(x[1])?;
            let count = number(&builder, 4) as usize;
            if &builder[..4] != b"2NBP" || count > SHADERS {
                return Err(fault("invalid NVN program builder"));
            }
            install(programs, call, address, &builder[16..16 + count * 16])?;
            call.cpu.x[0] = 1;
        }
        _ => return Ok(false),
    }
    Ok(true)
}
