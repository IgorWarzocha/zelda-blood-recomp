use super::super::{Error, Outcome, Runtime, memory::u64_at};
use crate::record::EventSignalMode;

impl Runtime {
    pub(in crate::native) fn event_api(
        &mut self,
        name: &str,
        cpu: &mut cpu::Cpu,
    ) -> Result<Option<Outcome>, Error> {
        let x = cpu.x;
        match name {
            "nvnEventBuilderSetDefaults" => self.write(x[0], &[0; 16])?,
            "nvnEventBuilderSetStorage" => {
                let mut bytes = [0; 16];
                bytes[..8].copy_from_slice(&x[1].to_le_bytes());
                bytes[8..].copy_from_slice(&x[2].to_le_bytes());
                self.write(x[0], &bytes)?;
            }
            "nvnEventInitialize" => {
                let builder = self.read(x[1], 16)?;
                let pool = u64_at(&builder, 0);
                let offset = u64_at(&builder, 8);
                if pool == 0 || offset > i64::MAX as u64 {
                    cpu.x[0] = 0;
                    return Ok(Some(Outcome::Done));
                }
                let pool_header = self.read(pool, 8)?;
                let flags = u32::from_le_bytes(pool_header[4..8].try_into().unwrap());
                let (base, size) = self.pool(pool)?;
                let Some(address) = base.checked_add(offset) else {
                    return Err(Error::Argument);
                };
                let writable = self
                    .shared
                    .memory
                    .lock()
                    .map_err(|_| Error::Memory { address, size: 4 })?
                    .writable(::memory::GuestAddr::new(address), 4);
                // Physical backing and virtual mappings do not share this
                // CPU atomic word. Never initialize a disconnected event.
                if flags & 0x301 != 0
                    || address & 3 != 0
                    || offset.checked_add(4).is_none_or(|end| end > size)
                    || !writable
                {
                    cpu.x[0] = 0;
                    return Ok(Some(Outcome::Done));
                }
                let mut bytes = [0; 16];
                bytes[..4].copy_from_slice(b"EVNT");
                bytes[8..].copy_from_slice(&address.to_le_bytes());
                self.write(x[0], &bytes)?;
                self.attach_event(address, true)?;
                // Initialization attaches existing storage. It does not reset
                // a CPU/GPU counter that the caller has already populated.
                cpu.x[0] = 1;
            }
            "nvnEventFinalize" => {
                let address = self.event_storage(x[0])?;
                self.attach_event(address, false)?;
                self.write(x[0], &[0; 4])?;
            }
            "nvnEventGetValue" => cpu.x[0] = u64::from(self.event_read(self.event_storage(x[0])?)?),
            "nvnEventSignal" => {
                let mode = match x[1] {
                    0 => EventSignalMode::Write,
                    1 => EventSignalMode::Add,
                    _ => return Err(Error::Argument),
                };
                self.signal_event_word(self.event_storage(x[0])?, mode, x[2] as u32, None)?;
            }
            _ => return Ok(None),
        }
        Ok(Some(Outcome::Done))
    }
}
