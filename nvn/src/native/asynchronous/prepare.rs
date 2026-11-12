//! Guest-thread preparation owns records and deferred bytes before enqueue.
use super::*;
use crate::record::Operand;
mod indirect;
mod native_roots;
mod storage;
pub(super) use native_roots::NativeRootInputs;
mod transfers;
pub(super) use transfers::TransferInputs;
mod vertices;
pub(super) use vertices::VertexInputs;

pub(super) struct Preparation {
    _texture_leases: crate::texture_lifetime::Leases,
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
        self.asynchronous.preparing.insert(
            id,
            Preparation {
                _texture_leases: commands.leases(&self.texture_owners),
                queue,
                commands,
                waits,
                cpu_waits: cpu_waits.clone(),
                cpu_ranges,
                access: None,
            },
        );
        if cpu_waits.is_empty() && self.preparation_replay_barrier(id)?.is_none() {
            self.finish_preparation(id)?;
            Ok(super::super::Outcome::Done)
        } else {
            Ok(super::super::Outcome::Prepare {
                id,
                waits: cpu_waits,
            })
        }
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
            .filter(|&epoch| !self.replay_epoch_done(epoch)))
    }
    pub fn finish_preparation(&mut self, id: u64) -> Result<(), Error> {
        if self.preparation_replay_barrier(id)?.is_some() {
            return Err(Error::Unsupported(
                "deferred CPU operands require their captured replay epoch".into(),
            ));
        }
        let mut p = self
            .asynchronous
            .preparing
            .remove(&id)
            .ok_or(Error::Argument)?;
        let access = p.access.take().ok_or(Error::Argument)?;
        access.run(|| self.read_prepared_operands(&mut p.commands))??;
        let mut bindings = self
            .asynchronous
            .bindings
            .get(&p.queue)
            .copied()
            .unwrap_or([[Default::default(); 18]; 8]);
        let mut ranges: Vec<_> = bindings.iter().flatten().copied().collect();
        let mut storage = self
            .asynchronous
            .storage_bindings
            .get(&p.queue)
            .copied()
            .unwrap_or([[Default::default(); 16]; 8]);
        let mut programs = self
            .asynchronous
            .program_bindings
            .get(&p.queue)
            .copied()
            .unwrap_or([None; 8]);
        let mut storage_ranges = Vec::new();
        let mut fixed_ranges = Vec::new();
        let mut transfer_inputs = self
            .asynchronous
            .transfer_inputs
            .get(&p.queue)
            .cloned()
            .unwrap_or_default();
        let mut vertex_inputs = self
            .asynchronous
            .vertex_inputs
            .get(&p.queue)
            .cloned()
            .unwrap_or_default();
        let mut native_inputs = self
            .asynchronous
            .native_roots
            .get(&p.queue)
            .cloned()
            .unwrap_or_default();
        let mut native_roots = Vec::new();
        for c in p.commands.capture() {
            indirect::capture(c, &mut fixed_ranges)?;
            transfer_inputs.record(self, c, &mut fixed_ranges)?;
            native_inputs.record(c)?;
            vertex_inputs.record(c, &mut fixed_ranges)?;
            if let Body::BindProgram(binding) = c {
                self.capture_program_binding(&mut programs, binding)?;
            }
            if let Body::BindUbo(b) | Body::BindSsbo(b) = c {
                let stage = usize::try_from(b.stage)
                    .ok()
                    .filter(|&n| n < 8)
                    .ok_or(Error::Argument)?;
                let is_storage = matches!(c, Body::BindSsbo(_));
                let slot = usize::try_from(b.index)
                    .ok()
                    .filter(|&n| n < if is_storage { 16 } else { 18 })
                    .ok_or(Error::Argument)?;
                let range = super::super::replay::Range {
                    address: b.address.value(),
                    size: b.size,
                };
                if is_storage {
                    storage[stage][slot] = range;
                } else {
                    bindings[stage][slot] = range;
                    ranges.push(range);
                }
            }
            self.capture_storage_consumers(c, &programs, &storage, &mut storage_ranges)?;
            self.capture_native_roots(
                c,
                &programs,
                &bindings,
                &storage,
                &native_inputs,
                &mut native_roots,
                &mut storage_ranges,
            )?;
        }
        storage_ranges.sort_unstable_by_key(|r| (r.address, r.size));
        storage_ranges.dedup_by_key(|r| (r.address, r.size));
        fixed_ranges.sort_unstable_by_key(|r| (r.address, r.size));
        fixed_ranges.dedup_by_key(|r| (r.address, r.size));
        let mut packet = self.capture_uniforms(ranges, storage_ranges, fixed_ranges)?;
        packet.native_roots = native_roots;
        self.asynchronous
            .native_roots
            .insert(p.queue, native_inputs);
        self.asynchronous.bindings.insert(p.queue, bindings);
        self.asynchronous.storage_bindings.insert(p.queue, storage);
        self.asynchronous.program_bindings.insert(p.queue, programs);
        self.asynchronous
            .vertex_inputs
            .insert(p.queue, vertex_inputs);
        self.asynchronous
            .transfer_inputs
            .insert(p.queue, transfer_inputs);
        let sequence = self.recordings.issue_owned();
        self.issue(
            p.queue,
            Kind::Commands {
                sequence,
                commands: p.commands,
                waits: p.waits,
            },
            packet,
        )?;
        Ok(())
    }

    fn read_prepared_operands(
        &self,
        commands: &mut crate::recording::Commands,
    ) -> Result<(), Error> {
        let deferred: Vec<_> = commands.deferred().collect();
        for index in deferred {
            let mut command = commands.get(index).ok_or(Error::Argument)?.clone();
            match &mut command {
                Body::PushConst(push) => {
                    if let Operand::Deferred { source, .. } = &push.words {
                        let count = usize::try_from(push.bytes).map_err(|_| Error::Argument)?;
                        if count == 0 || count > 256 || count % 4 != 0 {
                            return Err(Error::Argument);
                        }
                        let bytes = self.read(source.value(), count)?;
                        let mut words = [0; 64];
                        for (dst, bytes) in words.iter_mut().zip(bytes.chunks_exact(4)) {
                            *dst = u32::from_le_bytes(bytes.try_into().unwrap());
                        }
                        push.words = Operand::Immediate(words);
                    }
                }
                Body::BindTex(bind) | Body::BindImg(bind) | Body::BindSamp(bind) => {
                    if let Operand::Deferred { source, .. } = &bind.handles {
                        let count = usize::try_from(bind.count)
                            .ok()
                            .filter(|&n| n <= 32)
                            .ok_or(Error::Argument)?;
                        let bytes = self.read(source.value(), count * 8)?;
                        let mut handles = [0; 32];
                        for (dst, bytes) in handles.iter_mut().zip(bytes.chunks_exact(8)) {
                            *dst = u64::from_le_bytes(bytes.try_into().unwrap());
                        }
                        bind.handles = Operand::Immediate(handles);
                    }
                }
                _ => {}
            }
            commands.patch(index, command);
        }
        Ok(())
    }
}
