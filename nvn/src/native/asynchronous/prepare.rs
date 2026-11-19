//! Guest-thread preparation owns records and deferred bytes before enqueue.
use super::*;
use crate::record::Operand;
mod analysis;
pub use analysis::{PreparationAnalysis, PreparationAnalyzed};
mod capture;
mod indirect;
mod native_roots;
mod state;
pub use capture::{PreparationCompletion, PreparationWork};
pub(super) use state::QueueState as InputBindings;
mod storage;
pub(super) use native_roots::{CapturedRoots, NativeRootInputs};
mod transfers;
pub(super) use transfers::TransferInputs;
mod uniforms;
mod vertices;
pub(super) use vertices::VertexInputs;

pub(super) struct Preparation {
    pub(super) queue: u64,
    pub(super) commands: crate::recording::Commands,
    waits: Vec<u64>,
    pub(super) cpu_waits: Vec<u64>,
    pub(super) cpu_ranges: Vec<(u64, u64)>,
    pub(super) access: Option<CpuAccess>,
}
impl Runtime {
    pub(in crate::native) fn prepare_submission(
        &mut self,
        queue: u64,
        commands: crate::recording::Commands,
    ) -> Result<super::super::Outcome, Error> {
        self.publish_cpu_sources();
        self.device_modes(queue)?;
        let mut waits = Vec::new();
        let mut pool_deferred = false;
        let mut cpu_ranges = Vec::new();
        for command in commands
            .waits()
            .chain(commands.deferred().filter_map(|i| commands.get(i)))
        {
            match command {
                Body::WaitSync(wait) => {
                    let bytes = self.read(wait.sync.value(), 16)?;
                    let flags = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
                    if &bytes[..4] != b"SYNC" || !matches!(flags, 0 | 1 | 3) {
                        return Err(Error::Argument);
                    }
                    let ticket = super::super::memory::u64_at(&bytes, 8);
                    if flags != 0 && ticket != 0 {
                        if ticket > self.issued_ticket() {
                            return Err(Error::Unsupported(
                                "submission waits on an unissued ticket".into(),
                            ));
                        }
                        if !waits.contains(&ticket) {
                            waits.push(ticket);
                        }
                    }
                }
                Body::PushConst(push) => {
                    if let Operand::Deferred { source, .. } = &push.words {
                        cpu_ranges.push((source.value(), push.bytes.max(0) as u64));
                        pool_deferred |=
                            self.cpu_pool_overlap(source.value(), push.bytes.max(0) as u64);
                    }
                }
                Body::BindTex(bind) | Body::BindImg(bind) | Body::BindSamp(bind) => {
                    if let Operand::Deferred { source, .. } = &bind.handles {
                        cpu_ranges.push((source.value(), bind.count.max(0) as u64 * 8));
                        pool_deferred |=
                            self.cpu_pool_overlap(source.value(), bind.count.max(0) as u64 * 8);
                    }
                }
                _ => {}
            }
        }
        self.asynchronous.next_prepare = self
            .asynchronous
            .next_prepare
            .checked_add(1)
            .ok_or(Error::Argument)?;
        let id = self.asynchronous.next_prepare;
        let cpu_waits: Vec<_> = if pool_deferred {
            waits
                .iter()
                .copied()
                .filter(|&t| !self.ticket_done(t))
                .collect()
        } else {
            Vec::new()
        };
        platform::frame_trace::event(
            "preparation_requested",
            format_args!("preparation={id} queue={queue} waits={waits:?} cpu_waits={cpu_waits:?}"),
        );
        self.asynchronous.preparing.insert(
            id,
            Preparation {
                queue,
                commands,
                waits,
                cpu_waits: cpu_waits.clone(),
                cpu_ranges,
                access: None,
            },
        );
        Ok(super::super::Outcome::Prepare {
            id,
            waits: cpu_waits,
        })
    }
    pub fn preparation_replay_barrier(&mut self, id: u64) -> Result<Option<ReplayEpoch>, Error> {
        let p = self
            .asynchronous
            .preparing
            .get(&id)
            .ok_or(Error::Argument)?;
        if p.cpu_waits.iter().any(|&ticket| !self.ticket_done(ticket)) {
            return Err(Error::Unsupported(
                "deferred CPU operands still await producer tickets".into(),
            ));
        }
        if p.access.is_none() {
            // Do not reserve while waiting on logical producer tickets: that
            // could block the very GPU job which must satisfy those tickets.
            let access = self.reserve_cpu_access(&p.cpu_ranges)?;
            self.asynchronous.preparing.get_mut(&id).unwrap().access = Some(access);
        }
        let access = self.asynchronous.preparing[&id].access.as_ref().unwrap();
        Ok(access
            .replay_epoch()
            .filter(|&epoch| !self.replay_publication_done(epoch)))
    }
    fn read_prepared_operands(
        &self,
        commands: &mut crate::recording::Commands,
    ) -> Result<(), Error> {
        commands.bind_operands(
            |address, bytes| self.read(address, bytes),
            || Error::Argument,
        )
    }
}
