//! Guest submit, present, and finish against the installed renderer.
//!
//! The queue argument's guest address is the renderer queue id. Queue objects
//! stay in guest memory; this slice does not read their fields. Present checks
//! that the window pointer is non-null and does not read the window object.

use crate::record::{CommandHandle, Op};
use crate::recording::Recordings;

use super::error::Error;
use super::front::Front;
use super::gpu::accept;
use super::load::read_u64s;
use super::prepare;
use super::reach;
use super::translate;

impl Front {
    pub(crate) fn submit_commands(
        &mut self,
        queue: u64,
        count: i32,
        handles_addr: u64,
    ) -> Result<u64, Error> {
        accept(&self.gpu)?;
        if count < 0 || (count > 0 && handles_addr == 0) {
            return Err(Error::BadArgument);
        }
        let handles = command_handles(self.load.as_mut(), count, handles_addr)?;
        let replay = prepare::replay_handles(
            &self.recordings,
            self.load.as_mut(),
            &mut self.backend,
            &handles,
        )?;
        let (lists, skipped) = replay_lists(&self.recordings, &replay)?;
        let ticket = self
            .backend
            .submit(vk::Submission::new(queue, lists))
            .map_err(Error::Renderer)?;
        self.queues.insert(queue, ticket.value());
        self.unreplayed = skipped;
        let replayed = self.backend.replayed_submits();
        self.recordings.note_replayed(replayed);
        Ok(ticket.value())
    }

    pub(crate) fn present_texture(
        &mut self,
        queue: u64,
        window: u64,
        index: i32,
    ) -> Result<u64, Error> {
        accept(&self.gpu)?;
        if window == 0 || index < 0 {
            return Err(Error::BadArgument);
        }
        let ticket = self.backend.present(queue).map_err(Error::Renderer)?;
        self.queues.insert(queue, ticket.value());
        Ok(ticket.value())
    }

    pub(crate) fn finish_queue(&mut self, queue: u64) -> Result<(), Error> {
        accept(&self.gpu)?;
        let ticket = self.queues.get(&queue).copied().unwrap_or(0);
        reach::reach(&mut self.backend, ticket)?;
        let replayed = self.backend.replayed_submits();
        self.recordings.note_replayed(replayed);
        Ok(())
    }
}

fn command_handles(
    load: &mut dyn super::load::GuestLoad,
    count: i32,
    addr: u64,
) -> Result<Vec<CommandHandle>, Error> {
    if count == 0 {
        return Ok(Vec::new());
    }
    let words = read_u64s(load, addr, count as usize)?;
    Ok(words.into_iter().map(CommandHandle::new).collect())
}

fn replay_lists(
    recordings: &Recordings,
    handles: &[CommandHandle],
) -> Result<(Vec<Vec<vk::ReplayOp>>, Vec<Op>), Error> {
    let mut lists = Vec::with_capacity(handles.len());
    let mut skipped = Vec::new();
    for handle in handles {
        let records = recordings.recording(*handle).map_err(Error::Recording)?;
        let list = translate::translate(&records)?;
        lists.push(list.ops);
        skipped.extend(list.unreplayed);
    }
    Ok((lists, skipped))
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    use super::Front;
    use crate::command::CommandBuffer;
    use crate::entry::error::Error;
    use crate::entry::gpu::{Gpu, KernelDriver, PciSlot, AMD, NAVI48};
    use crate::entry::load::{GuestLoad, LoadError};
    use crate::record::{Barrier, Body, Draw, GuestAddr, Op};

    #[derive(Clone)]
    struct Map(Arc<Mutex<HashMap<u64, Vec<u8>>>>);

    impl GuestLoad for Map {
        fn load(&mut self, addr: u64, dst: &mut [u8]) -> Result<(), LoadError> {
            let map = self.0.lock().unwrap_or_else(|err| err.into_inner());
            for (base, bytes) in map.iter() {
                if addr < *base {
                    continue;
                }
                let start = (addr - *base) as usize;
                if start + dst.len() <= bytes.len() {
                    dst.copy_from_slice(&bytes[start..start + dst.len()]);
                    return Ok(());
                }
            }
            Err(LoadError {
                addr,
                len: dst.len(),
            })
        }
    }

    fn target() -> Gpu {
        Gpu {
            vendor: AMD,
            device: NAVI48,
            slot: PciSlot {
                bus: 1,
                device: 0,
                function: 0,
            },
            driver: KernelDriver::Amdgpu,
        }
    }

    #[test]
    fn a_draw_is_submitted_and_a_null_handle_list_is_not() {
        let map = Map(Arc::new(Mutex::new(HashMap::new())));
        let mut front = Front::new(target(), Box::new(map.clone())).unwrap();
        assert_eq!(front.submit_commands(7, -1, 0), Err(Error::BadArgument));
        assert_eq!(front.submit_commands(7, 1, 0), Err(Error::BadArgument));

        let mut cmd = CommandBuffer::new();
        cmd.initialize(GuestAddr::new(1));
        cmd.add_command_memory(Some(GuestAddr::new(0x1000)), 0, 1 << 20);
        cmd.add_control_memory(&front.recordings, GuestAddr::new(0x8000), 4096);
        cmd.begin_recording(|_, _| {});
        cmd.emit(Body::Barrier(Barrier { bits: 1 }));
        cmd.emit(Body::Draw(Draw {
            primitive: 4,
            first: 0,
            count: 3,
            base_instance: 0,
            instances: 1,
        }));
        let handle = cmd.end_recording(&front.recordings, |_, _| {}).unwrap();
        map.0
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .insert(0x2000, handle.value().to_le_bytes().to_vec());

        let ticket = front.submit_commands(7, 1, 0x2000).unwrap();
        assert!(ticket > 0);
        assert_eq!(front.unreplayed, vec![Op::Barrier]);
        front.finish_queue(7).unwrap();
        let draws: Vec<u32> = front
            .backend
            .recorded()
            .iter()
            .filter_map(|item| match &item.call {
                vk::Call::Draw(count) => Some(*count),
                _ => None,
            })
            .collect();
        assert_eq!(draws, vec![3]);
    }
}
