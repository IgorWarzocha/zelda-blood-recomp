//! Queries over the existing guest object ABI, not a second object registry.
mod multisample;
mod sampler;
mod state;
mod texture;
mod view;
mod window;

use super::{Error, Outcome, Runtime};

impl Runtime {
    pub(super) fn query(
        &mut self,
        name: &str,
        cpu: &mut cpu::Cpu,
    ) -> Result<Option<Outcome>, Error> {
        let handled = self.query_texture(name, cpu)?
            || self.query_multisample(name, cpu)?
            || self.query_view(name, cpu)?
            || self.query_sampler(name, cpu)?
            || self.query_window(name, cpu)?
            || self.query_state(name, cpu)?;
        Ok(handled.then_some(Outcome::Done))
    }
}

fn word(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

fn wide(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap())
}

fn at(address: u64, offset: u64) -> Result<u64, Error> {
    address.checked_add(offset).ok_or(Error::Argument)
}
