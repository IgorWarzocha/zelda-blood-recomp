use super::*;

pub(super) fn invoke(name: &str, cpu: &mut cpu::Cpu) -> Result<(), BootFault> {
    let ranges = nvn::native::cpu_operand_ranges(name, cpu);
    if ranges.is_empty() {
        return invoke_inner(name, cpu);
    }
    // ABI value structs can share a guarded page with a GPU-produced value.
    // Admit the actual CPU operands before either dispatch path, retaining
    // their reservation through callbacks and the complete SDK operation.
    let access = reserve_cpu_access(cpu, &ranges)?;
    access.run(|| invoke_inner(name, cpu)).map_err(fault)?
}

fn invoke_inner(name: &str, cpu: &mut cpu::Cpu) -> Result<(), BootFault> {
    if name == "nvnQueuePresentTexture" {
        let size = input::window::GameWindow::attached().client_size();
        let width = u32::try_from(size.width).map_err(fault)?;
        let height = u32::try_from(size.height).map_err(fault)?;
        state(cpu, |state, _| {
            state
                .runtime
                .set_window_extent(width, height)
                .map_err(fault)
        })?;
    }
    let registers = cpu.x;
    let call_error = |detail: nvn::native::Error| {
        let args = registers[..8]
            .iter()
            .map(|value| format!("{value:#x}"))
            .collect::<Vec<_>>()
            .join(", ");
        BootFault::Graphics {
            detail: format!(
                "{name}, lr={:#x}, args=[{args}]: {detail:#x?}",
                registers[30]
            ),
        }
    };
    // These APIs touch only guest-owned value structs or fixed NVN ABI
    // properties. Reuse their owning implementation without waiting for a
    // renderer-wide lock held across physical GPU submissions/fences. They
    // cannot create resources, record commands, publish completion or callback.
    if active::with_rest(|rest| nvn::native::invoke_cpu(&rest.space, name, cpu))
        .map_err(&call_error)?
    {
        return Ok(());
    }
    if nvn::native::Runtime::needs_visibility_barrier(name)
        && let Some(ticket) = state(cpu, |s, cpu| {
            Ok(s.runtime.visibility_barrier(name, cpu.x[0]))
        })?
    {
        let queue_only = matches!(name, "nvnQueueFinalize" | "nvnQueueInitialize");
        wait_until(cpu, |s| {
            Ok(if queue_only {
                s.runtime.ticket_done(ticket)
            } else {
                s.runtime.order_done(ticket)
            })
        })?;
    }
    let mut outcome = frontend_state(cpu, name, &call_error, |state, cpu| {
        state.runtime.invoke(name, cpu).map_err(&call_error)
    })?;
    loop {
        match outcome {
            nvn::native::Outcome::Done => {
                if matches!(
                    name,
                    "nvnQueueSubmitCommands"
                        | "nvnQueuePresentTexture"
                        | "nvnQueueFlush"
                        | "nvnEventSignal"
                ) {
                    // The word or the queued job is published before this wake.
                    // Recording a command or reading a predicate is not replay
                    // progress. A CPU event signal is: a queue may be parked
                    // on that word.
                    active::with_rest(|rest| rest.workers.wake().notify());
                }
                if name == "nvnQueueSubmitCommands" {
                    wait_until(cpu, |s| {
                        s.runtime
                            .replay_backpressure()
                            .map(|p| !p)
                            .map_err(&call_error)
                    })?;
                }
                if name == "nvnQueuePresentTexture" {
                    wait_until(cpu, |s| {
                        s.runtime
                            .present_backpressure()
                            .map(|p| !p)
                            .map_err(&call_error)
                    })?;
                }
                return Ok(());
            }
            nvn::native::Outcome::Callback {
                address,
                args,
                resume,
            } => {
                crate::enter::call_guest(cpu, address, &args)?;
                outcome = state(cpu, |state, cpu| {
                    state.runtime.resume(resume, cpu).map_err(&call_error)
                })?;
            }
            nvn::native::Outcome::Prepare { id, waits } => {
                for ticket in waits {
                    wait_until(cpu, |s| Ok(s.runtime.ticket_done(ticket)))?;
                }
                super::visibility::drive(cpu, |runtime| {
                    runtime
                        .take_preparation_visibility_work(id)
                        .map_err(&call_error)
                })?;
                state(cpu, |s, _| {
                    s.runtime.finish_preparation(id).map_err(&call_error)
                })?;
                outcome = nvn::native::Outcome::Done;
            }
            nvn::native::Outcome::Wait {
                ticket,
                timeout_ns,
                success,
            } => {
                let started = std::time::Instant::now();
                let workers = active::with_rest(|rest| rest.workers.clone());
                let graphics = active::with_rest(|rest| rest.graphics.clone());
                let deadline = if timeout_ns == u64::MAX {
                    None
                } else {
                    Some(
                        started
                            .checked_add(std::time::Duration::from_nanos(timeout_ns))
                            .ok_or_else(|| fault("NVN wait deadline overflow"))?,
                    )
                };
                let poll = |s: &mut State| {
                    if s.runtime.ticket_done(ticket) {
                        return Ok(Some(true));
                    }
                    if timeout_ns != u64::MAX
                        && started.elapsed().as_nanos() >= u128::from(timeout_ns)
                    {
                        return Ok(Some(false));
                    }
                    Ok(None)
                };
                let done = match try_state(&graphics, poll)?.flatten() {
                    Some(done) => done,
                    None => workers.wait_host_notified(cpu, deadline, || {
                        let mut state = graphics
                            .lock()
                            .map_err(|_| BootFault::Poisoned { what: "graphics" })?;
                        poll(&mut state)
                    })?,
                };
                cpu.x[0] = if done { success } else { 2 };
                return Ok(());
            }
            nvn::native::Outcome::Finish { queue } => {
                let ticket = state(cpu, |s, _| Ok(s.runtime.last_ticket(queue)))?;
                wait_until(cpu, |s| Ok(s.runtime.ticket_done(ticket)))?;
                return frontend_state(cpu, "nvnQueueFinish", &call_error, |state, _| {
                    state.runtime.finish_queue(queue).map_err(&call_error)
                });
            }
        }
    }
}

/// Reserve all ranges atomically and publish their GPU-owned bytes before
/// admission. The returned token must cover the actual CPU memory operation.
pub(crate) fn reserve_cpu_access(
    cpu: &mut cpu::Cpu,
    ranges: &[(u64, u64)],
) -> Result<nvn::CpuAccess, BootFault> {
    let (reservations, space) =
        active::with_rest(|rest| (rest.cpu_access_reservations.clone(), rest.space.clone()));
    let guard = space
        .lock()
        .map_err(|_| BootFault::Poisoned { what: "memory" })?
        .cpu_guard();
    let pages = if guard.is_some_and(|guard| guard.is_active()) {
        Some(cpu_page_ranges(ranges)?)
    } else {
        None
    };
    // A neighbouring GPU byte write can revoke this operand's entire page.
    // Keep that page excluded through the actual CPU access, not only during
    // the visibility loan whose temporary page reservation ends at commit.
    let ranges = pages.as_deref().unwrap_or(ranges);
    let access = reservations.reserve_cpu_access(ranges).map_err(fault)?;
    let needs_visibility = reservations
        .cpu_access_needs_visibility(&access)
        .map_err(fault)?;
    // The reservation excludes new overlapping producers. No captured dirty
    // owner means this CPU-only copy needs neither a GPU loan nor core-away.
    // Experimental resident images can outlive their released writer epoch.
    if needs_visibility {
        super::visibility::drive(cpu, |runtime| {
            runtime.take_cpu_visibility_work(&access).map_err(fault)
        })?;
    }
    Ok(access)
}

fn cpu_page_ranges(ranges: &[(u64, u64)]) -> Result<Vec<(u64, u64)>, BootFault> {
    let mask = memory::PAGE_SIZE - 1;
    let mut pages = Vec::with_capacity(ranges.len());
    for &(address, size) in ranges {
        if size == 0 {
            continue;
        }
        let end = address
            .checked_add(size)
            .and_then(|end| end.checked_add(mask))
            .map(|end| end & !mask)
            .ok_or_else(|| fault("CPU page reservation overflow"))?;
        pages.push((address & !mask, end));
    }
    pages.sort_unstable();
    let mut merged: Vec<(u64, u64)> = Vec::with_capacity(pages.len());
    for (start, end) in pages {
        if let Some(last) = merged.last_mut().filter(|last| start <= last.1) {
            last.1 = last.1.max(end);
        } else {
            merged.push((start, end));
        }
    }
    Ok(merged
        .into_iter()
        .map(|(start, end)| (start, end - start))
        .collect())
}

/// Renderer consumers need atomic admission with their actual frontend call.
/// Checking availability in a separate lock would race the next worker loan.
/// Recording, enqueue and metadata APIs do not wait on renderer ownership.
fn frontend_state<T>(
    cpu: &mut cpu::Cpu,
    name: &str,
    call_error: impl Fn(nvn::native::Error) -> BootFault,
    body: impl FnOnce(&mut State, &mut cpu::Cpu) -> Result<T, BootFault>,
) -> Result<T, BootFault> {
    enum Admission<T> {
        Wait(nvn::ReplayEpoch),
        Visibility(nvn::native::VisibilityWork),
        Ready(T),
    }
    let mut body = Some(body);
    loop {
        let admission = state(cpu, |s, cpu| {
            if let Some(epoch) = s
                .runtime
                .frontend_replay_barrier(name, cpu)
                .map_err(&call_error)?
            {
                return Ok(Admission::Wait(epoch));
            }
            if let Some(work) = s
                .runtime
                .take_visibility_work(name, cpu)
                .map_err(&call_error)?
            {
                return Ok(Admission::Visibility(work));
            }
            body.take().expect("frontend body executes once")(s, cpu).map(Admission::Ready)
        })?;
        match admission {
            Admission::Ready(value) => return Ok(value),
            Admission::Wait(epoch) => {
                wait_until(cpu, |s| Ok(s.runtime.replay_epoch_done(epoch)))?;
            }
            Admission::Visibility(work) => {
                // This is a real CPU consumer, so release its virtual core
                // during physical/canonical visibility work. As in state(),
                // only an independent register payload enters the wait body.
                let mut registers = cpu::Cpu::new();
                registers.x = cpu.x;
                registers.v = cpu.v;
                let graphics = active::with_rest(|rest| rest.graphics.clone());
                let workers = active::with_rest(|rest| rest.workers.clone());
                let mut work = Some(work);
                let result = workers.wait_host_notified(cpu, None, || {
                    let completion = work.take().expect("visibility executes once").execute();
                    let mut state = graphics
                        .lock()
                        .map_err(|_| BootFault::Poisoned { what: "graphics" })?;
                    state
                        .runtime
                        .commit_visibility_work(completion)
                        .map_err(&call_error)?;
                    // Return the renderer and invoke atomically. A replay may
                    // not overtake the visibility result before its consumer.
                    let result = body.take().expect("frontend body executes once")(
                        &mut state,
                        &mut registers,
                    );
                    drop(state);
                    workers.wake().notify();
                    result.map(Some)
                });
                cpu.x = registers.x;
                cpu.v = registers.v;
                if let Some(work) = work {
                    // wait_host can stop before its first poll. Still return
                    // the owned renderer, without invoking the stopped call.
                    // Preserve that original guest failure if cleanup fails.
                    let completion = work.execute();
                    let cleanup = (|| {
                        graphics
                            .lock()
                            .map_err(|_| BootFault::Poisoned { what: "graphics" })?
                            .runtime
                            .commit_visibility_work(completion)
                            .map_err(&call_error)
                    })();
                    workers.wake().notify();
                    return result.and_then(|value| cleanup.map(|_| value));
                }
                return result;
            }
        }
    }
}
