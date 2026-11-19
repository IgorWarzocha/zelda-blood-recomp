use super::*;

pub(super) fn invoke(
    route: nvn_old::native::Route,
    name: &str,
    cpu: &mut cpu::Cpu,
) -> Result<(), BootFault> {
    if name == "nvnDeviceGetTimestampInNanoseconds" {
        // Only the returned scalar consumes this checked canonical copy. It
        // neither admits guest PTEs nor weakens the ordinary operand path.
        let address = cpu.x[1];
        let value = active::with_rest(|rest| {
            rest.legacy_graphics()
                .api
                .try_counter_timestamp(&rest.legacy_graphics().reservations, address)
        })
        .map_err(|detail| invocation_error(name, &cpu.x, detail))?;
        if let Some(value) = value {
            cpu.x[0] = value;
            return Ok(());
        }
    }
    let record = if route == nvn_old::native::Route::Operands {
        Some(
            nvn_old::native::RecordCall::decode(name, cpu)
                .map_err(|e| invocation_error(name, &cpu.x, e))?
                .ok_or_else(|| fault("invalid SDK operand route"))?,
        )
    } else {
        None
    };
    let ranges = if let Some(call) = &record {
        if let Some(range) = call.range() {
            vec![range]
        } else {
            return active::with_rest(|rest| call.record(&rest.legacy_graphics().api))
                .map_err(|e| invocation_error(name, &cpu.x, e));
        }
    } else if route == nvn_old::native::Route::CpuValue {
        nvn_old::native::cpu_value_ranges(name, cpu)
    } else {
        Vec::new()
    };
    if ranges.is_empty() {
        return invoke_inner(route, name, cpu);
    }
    // ABI value structs can share a guarded page with a GPU-produced value.
    // Admit the actual CPU operands before either dispatch path, retaining
    // their reservation through callbacks and the complete SDK operation.
    let reservations = active::with_rest(|rest| rest.legacy_graphics().reservations.clone());
    let mut access = reservations.reserve_cpu_access(&ranges).map_err(fault)?;
    if reservations
        .cpu_access_needs_visibility(&access)
        .map_err(fault)?
    {
        if let Some(call) = &record {
            let admitted = active::with_rest(|rest| {
                rest.legacy_graphics()
                    .api
                    .try_record_canonical(call, access)
            })
            .map_err(|detail| invocation_error(name, &cpu.x, detail))?;
            let Some(original) = admitted else {
                return Ok(());
            };
            access = original;
        }
        drive_cpu_access(cpu, name, &access)?;
    }
    if let Some(call) = &record {
        return active::with_rest(|rest| rest.legacy_graphics().api.record_admitted(call, access))
            .map_err(|detail| invocation_error(name, &cpu.x, detail));
    }
    access
        .run(|| invoke_inner(route, name, cpu))
        .map_err(fault)?
}

fn invocation_error(
    name: &str,
    registers: &[u64; 32],
    detail: nvn_old::native::Error,
) -> BootFault {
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
}

fn invoke_inner(
    route: nvn_old::native::Route,
    name: &str,
    cpu: &mut cpu::Cpu,
) -> Result<(), BootFault> {
    if name == "nvnQueuePresentTexture" {
        let size = input::window::GameWindow::attached().client_size();
        let width = u32::try_from(size.width).map_err(fault)?;
        let height = u32::try_from(size.height).map_err(fault)?;
        state(cpu, |state, _| {
            state
                .legacy()
                .set_window_extent(width, height)
                .map_err(fault)
        })?;
    }
    let registers = cpu.x;
    let call_error = |detail: nvn_old::native::Error| invocation_error(name, &registers, detail);
    // CPU value APIs and recording retain any admitted operands. Recording
    // emits typed bodies under Runtime's shared command-store lock without
    // frontend/capture admission. Resource lifecycle, callbacks and completion
    // remain with their ordinary owners.
    if matches!(
        route,
        nvn_old::native::Route::CpuValue | nvn_old::native::Route::CpuRecord
    ) {
        return active::with_rest(|rest| rest.legacy_graphics().api.invoke(route, name, cpu))
            .map_err(&call_error);
    }
    let mut outcome = frontend_state(cpu, name, &call_error, |state, cpu| {
        state.legacy().invoke(route, name, cpu).map_err(&call_error)
    })?;
    loop {
        match outcome {
            nvn_old::native::Outcome::Done => {
                if matches!(
                    name,
                    "nvnQueueSubmitCommands"
                        | "nvnQueuePresentTexture"
                        | "nvnQueueWaitSync"
                        | "nvnQueueFlush"
                        | "nvnEventSignal"
                ) {
                    // The word or the queued job is published before this wake.
                    // Recording a command or reading a predicate is not replay
                    // progress. A CPU event signal is: a queue may be parked
                    // on that word.
                    active::with_rest(|rest| rest.workers.graphics_progress().queue_changed());
                }
                if name == "nvnQueueSubmitCommands" {
                    wait_until(cpu, |s| {
                        s.legacy()
                            .replay_backpressure()
                            .map(|p| !p)
                            .map_err(&call_error)
                    })?;
                }
                if name == "nvnQueuePresentTexture" {
                    wait_until(cpu, |s| {
                        s.legacy()
                            .present_backpressure()
                            .map(|p| !p)
                            .map_err(&call_error)
                    })?;
                }
                return Ok(());
            }
            nvn_old::native::Outcome::Callback {
                address,
                args,
                resume,
            } => {
                crate::enter::call_guest(cpu, address, &args)?;
                // Recorder callbacks retain the same capture-independent
                // admission as the command-buffer operation they continue.
                let continuation = if name.starts_with("nvnCommandBuffer") {
                    name
                } else {
                    ""
                };
                outcome = frontend_state(cpu, continuation, &call_error, |state, cpu| {
                    state.legacy().resume(resume, cpu).map_err(&call_error)
                })?;
            }
            nvn_old::native::Outcome::Prepare { id, waits } => {
                for ticket in waits {
                    wait_until(cpu, |s| Ok(s.legacy().ticket_done(ticket)))?;
                }
                super::visibility::drive(cpu, |runtime| {
                    runtime
                        .take_preparation_visibility_work(id)
                        .map_err(&call_error)
                })?;
                super::preparation::drive(cpu, id)?;
                outcome = nvn_old::native::Outcome::Done;
            }
            nvn_old::native::Outcome::Wait {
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
                    if s.legacy().ticket_done(ticket) {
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
            nvn_old::native::Outcome::Finish { queue } => {
                let ticket = state(cpu, |s, _| Ok(s.legacy().last_ticket(queue)))?;
                wait_until(cpu, |s| Ok(s.legacy().ticket_done(ticket)))?;
                return frontend_state(cpu, "nvnQueueFinish", &call_error, |state, _| {
                    state.legacy().finish_queue(queue).map_err(&call_error)
                });
            }
        }
    }
}

pub(crate) fn drive_cpu_access(
    cpu: &mut cpu::Cpu,
    operation: &str,
    access: &nvn_old::CpuAccess,
) -> Result<(), BootFault> {
    let _trace = platform::frame_trace::Span::begin(
        "cpu_visibility_request",
        format_args!(
            "operation={operation} producer={:?} lr={:#x}",
            access.replay_epoch(),
            cpu.x[30]
        ),
    );
    super::visibility::drive(cpu, |runtime| {
        runtime.take_cpu_visibility_work(access).map_err(fault)
    })
}

/// Renderer consumers need atomic admission with their actual frontend call.
/// Checking availability in a separate lock would race the next worker loan.
/// Recording, enqueue and metadata APIs do not wait on renderer ownership.
fn frontend_state<T>(
    cpu: &mut cpu::Cpu,
    name: &str,
    call_error: impl Fn(nvn_old::native::Error) -> BootFault,
    body: impl FnOnce(&mut State, &mut cpu::Cpu) -> Result<T, BootFault>,
) -> Result<T, BootFault> {
    enum Admission<T> {
        Capturing,
        Ticket(u64, bool),
        Wait(nvn_old::ReplayEpoch),
        // A renderer loan is exceptional. Its storage must not enlarge every
        // Ready result moved through frontend admission and host waits.
        Visibility(Box<nvn_old::native::VisibilityWork>),
        Ready(T),
    }
    let mut body = Some(body);
    let mut visibility_ticket = None;
    loop {
        let admission = state(cpu, |s, cpu| {
            if s.legacy().preparation_blocks_call(name) {
                return Ok(Admission::Capturing);
            }
            if let Some(ticket) = *visibility_ticket
                .get_or_insert_with(|| s.legacy().visibility_barrier(name, cpu.x[0]))
            {
                let queue_only = matches!(name, "nvnQueueFinalize" | "nvnQueueInitialize");
                let done = if queue_only {
                    s.legacy().ticket_done(ticket)
                } else {
                    s.legacy().order_done(ticket)
                };
                if !done {
                    return Ok(Admission::Ticket(ticket, queue_only));
                }
            }
            if let Some(epoch) = s
                .legacy()
                .frontend_replay_barrier(name, cpu)
                .map_err(&call_error)?
            {
                return Ok(Admission::Wait(epoch));
            }
            if let Some(work) = s
                .legacy()
                .take_visibility_work(name, cpu)
                .map_err(&call_error)?
            {
                return Ok(Admission::Visibility(Box::new(work)));
            }
            body.take().expect("frontend body executes once")(s, cpu).map(Admission::Ready)
        })?;
        match admission {
            Admission::Capturing => {
                wait_on(
                    cpu,
                    |progress| &progress.capture,
                    |s| Ok(!s.legacy().preparation_blocks_call(name)),
                )?;
            }
            Admission::Ticket(ticket, queue_only) => {
                wait_until(cpu, |s| {
                    Ok(if queue_only {
                        s.legacy().ticket_done(ticket)
                    } else {
                        s.legacy().order_done(ticket)
                    })
                })?;
            }
            Admission::Ready(value) => return Ok(value),
            Admission::Wait(epoch) => {
                wait_until(cpu, |s| Ok(s.legacy().replay_epoch_done(epoch)))?;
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
                let progress = workers.graphics_progress();
                let mut work = Some(work);
                let result = workers.wait_host_once(cpu, || {
                    let completion = work.take().expect("visibility executes once").execute();
                    // Return the renderer and invoke atomically. A replay may
                    // not overtake the visibility result before its consumer.
                    visibility::commit(&graphics, progress, completion, &call_error, |state| {
                        body.take().expect("frontend body executes once")(state, &mut registers)
                    })
                });
                cpu.x = registers.x;
                cpu.v = registers.v;
                if let Some(work) = work {
                    // wait_host can stop before its first poll. Still return
                    // the owned renderer, without invoking the stopped call.
                    // Preserve that original guest failure if cleanup fails.
                    let completion = work.execute();
                    let cleanup = visibility::commit(
                        &graphics,
                        progress,
                        completion,
                        &call_error,
                        |_| Ok(()),
                    );
                    return result.and_then(|value| cleanup.map(|_| value));
                }
                return result;
            }
        }
    }
}
