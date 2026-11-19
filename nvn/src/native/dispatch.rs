//! The installed procedure selects its owner; no probing unrelated APIs.
use super::*;
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Route {
    Admin,
    Array,
    BindProgram,
    Command,
    Counter,
    CpuRecord,
    CpuValue,
    Descriptor,
    Device,
    Event,
    Finish,
    Hint,
    Mode,
    Multisample,
    Object,
    Operands,
    Pool,
    Present,
    Program,
    ProgramBuilder,
    Queue,
    RecordEvent,
    RecordTexture,
    Sampler,
    State,
    StateQuery,
    Submit,
    Texture,
    TextureRegion,
    Transfer,
    View,
    Window,
}
impl Runtime {
    pub fn invoke(
        &mut self,
        route: Route,
        name: &str,
        cpu: &mut cpu::Cpu,
    ) -> Result<Outcome, Error> {
        if self.preparation_blocks_call(name) {
            return Err(Error::Unsupported(format!(
                "{name} requires input capture admission"
            )));
        }
        if self.frontend_replay_barrier(name, cpu)?.is_some() {
            return Err(Error::Unsupported(format!(
                "{name} requires renderer epoch admission"
            )));
        }
        let packaged_texture = name == "nvnTextureInitialize"
            && u64::from_le_bytes(
                self.read(cpu.x[1].checked_add(80).ok_or(Error::Argument)?, 8)?
                    .try_into()
                    .unwrap(),
            ) != 0;
        if packaged_texture
            || matches!(
                name,
                "nvnTextureWriteTexels"
                    | "nvnTextureWriteTexelsStrided"
                    | "nvnTextureFlushTexels"
                    | "nvnTextureInvalidateTexels"
                    | "nvnMemoryPoolInitialize"
                    | "nvnMemoryPoolMapVirtual"
                    | "nvnMemoryPoolFinalize"
                    | "nvnMemoryPoolFlushMappedRange"
                    | "nvnBufferFlushMappedRange"
            )
        {
            self.publish_cpu_sources();
        }
        use Route::*;
        let unsupported = || Error::Unsupported(name.into());
        match route {
            Operands | CpuRecord | CpuValue => Err(unsupported()),
            Pool => {
                let object = cpu.x[0];
                let old = if matches!(name, "nvnMemoryPoolInitialize" | "nvnMemoryPoolFinalize") {
                    self.pool_info(object).ok()
                } else {
                    None
                };
                let result = self.pool_api(name, cpu)?.ok_or_else(unsupported)?;
                if let Some(old) = old
                    && !self
                        .pool_info(object)
                        .is_ok_and(|new| new.serial == old.serial)
                {
                    self.retire_pool_descriptors(old)?;
                }
                Ok(result)
            }
            Admin => self.admin(name, cpu)?.ok_or_else(unsupported),
            TextureRegion => self.texture_region_api(name, cpu)?.ok_or_else(unsupported),
            Event => self.event_api(name, cpu)?.ok_or_else(unsupported),
            Submit => self.submit(cpu),
            Present => self.present(cpu),
            Finish => Ok(Outcome::Finish { queue: cpu.x[0] }),
            Command => self.command(name, cpu),
            Hint | Array | Mode | StateQuery | Multisample => {
                let ok = match route {
                    Hint => self.record_hints(name, cpu)?,
                    Array => self.record_arrays(name, &cpu.x)?,
                    Mode => self.command_mode(name, &cpu.x)?,
                    StateQuery => self.query_state(name, cpu)?,
                    Multisample => self.query_multisample(name, cpu)?,
                    _ => unreachable!(),
                };
                ok.then_some(Outcome::Done).ok_or_else(unsupported)
            }
            BindProgram | Transfer | RecordTexture | Counter | RecordEvent => {
                self.record_command(route, name, &cpu.x)
            }
            ProgramBuilder => self.program_builder(name, cpu),
            Program => self.program(name, cpu),
            Descriptor => self.descriptor(name, cpu),
            View | Texture | Sampler | Window => {
                let queried = match route {
                    View => self.query_view(name, cpu)?,
                    Texture => self.query_texture(name, cpu)?,
                    Sampler => self.query_sampler(name, cpu)?,
                    Window => self.query_window(name, cpu)?,
                    _ => unreachable!(),
                };
                if queried {
                    return Ok(Outcome::Done);
                }
                match route {
                    View => self.texture_view(name, cpu),
                    Texture => self.texture(name, cpu),
                    Sampler => self.sampler(name, cpu),
                    Window => self.window(name, cpu),
                    _ => unreachable!(),
                }
            }
            State => self.state_object(name, cpu),
            Device => self.device(name, cpu),
            Queue => self.queue(name, cpu),
            Object => self.object(name, cpu),
        }
    }
}
