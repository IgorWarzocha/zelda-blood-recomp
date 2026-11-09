use super::Scheduler;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ListRead {
    Pending { tick: u64 },
    Words(Vec<u32>),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StepResult {
    Idle,
    Suspended,
    Advanced,
}

pub(crate) fn step(sched: &mut Scheduler, id: u64) -> StepResult {
    let result = attempt(sched, id);
    if let Some(channel) = sched.channels.get_mut(&id) {
        channel.resumed_list_read = false;
    }
    result
}

fn attempt(sched: &mut Scheduler, id: u64) -> StepResult {
    if pending_holds(sched, id) {
        return StepResult::Suspended;
    }
    if sched
        .channels
        .get(&id)
        .is_some_and(|channel| channel.acquire_waiting)
    {
        return StepResult::Suspended;
    }
    let Some(list) = current_entry(sched, id) else {
        return StepResult::Idle;
    };
    match read_body(sched, id, list) {
        ListRead::Pending { .. } => StepResult::Suspended,
        ListRead::Words(words) => {
            if let Some(channel) = sched.channels.get_mut(&id) {
                channel.parsed.push(words);
                channel.index += 1;
            }
            StepResult::Advanced
        }
    }
}

fn current_entry(sched: &Scheduler, id: u64) -> Option<u64> {
    let channel = sched.channels.get(&id)?;
    channel.entries.get(channel.index).copied()
}

/// Finish a pending copy before this step's read. `true` means still waiting.
/// A channel with no entry cursor belongs to replay's list read and is left alone.
fn pending_holds(sched: &mut Scheduler, id: u64) -> bool {
    if current_entry(sched, id).is_none() {
        return false;
    }
    let tick = sched
        .channels
        .get(&id)
        .and_then(|channel| channel.pending_tick);
    let Some(tick) = tick else { return false };
    if !sched.tick_done(tick) {
        return true;
    }
    if let Some(channel) = sched.channels.get_mut(&id) {
        channel.pending_tick = None;
        channel.pending_list = None;
        channel.resumed_list_read = true;
    }
    false
}

pub(crate) fn read_body(sched: &mut Scheduler, id: u64, list: u64) -> ListRead {
    let Some(memory) = sched.memory.get(&list).cloned() else {
        return ListRead::Words(Vec::new());
    };
    if !memory.gpu_written {
        return ListRead::Words(memory.words);
    }
    let resumed = sched
        .channels
        .get_mut(&id)
        .map(|channel| std::mem::replace(&mut channel.resumed_list_read, false))
        .unwrap_or(false);
    if !resumed {
        if let Some(channel) = sched.channels.get_mut(&id) {
            channel.writer_waits.push(list);
        }
    }
    if !copy_ready(sched, memory.copy_tick) {
        if let Some(channel) = sched.channels.get_mut(&id) {
            channel.pending_tick = Some(memory.copy_tick);
            channel.pending_list = Some(list);
        }
        return ListRead::Pending {
            tick: memory.copy_tick,
        };
    }
    ListRead::Words(memory.words)
}

fn copy_ready(sched: &mut Scheduler, tick: u64) -> bool {
    if tick == 0 {
        return true;
    }
    if tick > sched.submitted {
        sched.note_unsubmitted(tick);
        return false;
    }
    tick <= sched.done
}
