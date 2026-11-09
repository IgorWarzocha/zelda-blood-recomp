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
