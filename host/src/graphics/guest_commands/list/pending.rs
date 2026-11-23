//! Keep a detached native recording at its original queue point until its
//! driver executables arrive. Reused list variants share the compiled program.
use super::*;

pub(in crate::graphics::guest_commands) struct Pending(Mutex<State>);

enum State {
    Recording(Option<nvn::Recording>, Option<usize>),
    Encoding(nvn::Program, Option<usize>),
    Finished(Result<nvn::Program, BootFault>),
}

impl Pending {
    pub(in crate::graphics::guest_commands) fn refers_to(
        &self,
        query: &impl nvn::ResourceQuery,
    ) -> Result<bool, BootFault> {
        let state = self
            .0
            .lock()
            .map_err(|_| fault("poisoned pending NVN program"))?;
        Ok(match &*state {
            State::Recording(recording, _) => recording.as_ref().unwrap().refers_to(query),
            State::Encoding(program, _) => program.refers_to(query),
            State::Finished(Ok(program)) => program.refers_to(query),
            State::Finished(Err(_)) => false,
        })
    }

    /// Failure-only classification of the same current operands as `refers_to`.
    pub(in crate::graphics::guest_commands) fn resource_match(
        &self,
        query: &impl nvn::ResourceQuery,
    ) -> Result<Option<nvn::ResourceMatch>, BootFault> {
        let state = self
            .0
            .lock()
            .map_err(|_| fault("poisoned pending NVN program"))?;
        Ok(match &*state {
            State::Recording(recording, _) => recording.as_ref().unwrap().resource_match(query),
            State::Encoding(program, _) | State::Finished(Ok(program)) => {
                program.resource_match(query)
            }
            State::Finished(Err(_)) => None,
        })
    }

    pub(super) fn new(recording: nvn::Recording) -> Self {
        Self(Mutex::new(State::Recording(Some(recording), None)))
    }

    pub(in crate::graphics::guest_commands) fn poll(
        &self,
        device: &nvn::Device,
        records: &nvn::RecordingPool,
        demand: impl FnOnce(usize),
    ) -> Result<Option<nvn::Program>, BootFault> {
        let mut state = self
            .0
            .lock()
            .map_err(|_| fault("poisoned pending NVN program"))?;
        if let State::Recording(recording, blocker) = &mut *state {
            let cut = self as *const Self as usize;
            match recording.as_ref().unwrap().blocking_pipeline() {
                Ok(Some(pso)) => {
                    if *blocker != Some(pso) {
                        *blocker = Some(pso);
                        demand(pso);
                        platform::frame_trace::event(
                            "nvn_graphics_pso",
                            format_args!("phase=issue_blocked cut={cut} pso={pso}"),
                        );
                    }
                    return Ok(None);
                }
                Ok(None) => {
                    // Pipeline readiness admits the same detached recording
                    // path as an immediately ready list. Physical encoding
                    // must not return to the shared SDK owner on this edge.
                    let program = device
                        .finish_retained(recording.take().unwrap(), records)
                        .map_err(fault);
                    if let (Some(pso), Ok(program)) = (*blocker, &program) {
                        platform::frame_trace::event(
                            "nvn_graphics_pso",
                            format_args!(
                                "phase=recording_admitted cut={cut} pso={pso} program={}",
                                program.lifetime_key().0,
                            ),
                        );
                    }
                    *state = match program {
                        Ok(program) => State::Encoding(program, *blocker),
                        Err(error) => State::Finished(Err(error)),
                    };
                }
                Err(error) => *state = State::Finished(Err(fault(error))),
            }
        }
        if let State::Encoding(program, blocker) = &*state {
            let result = match program.prepared().map_err(fault) {
                Ok(None) => return Ok(None),
                Ok(Some(ready)) => {
                    if let Some(pso) = blocker {
                        platform::frame_trace::event(
                            "nvn_graphics_pso",
                            format_args!(
                                "phase=issue_ready cut={} pso={pso} program={}",
                                self as *const Self as usize,
                                ready.lifetime_key().0,
                            ),
                        );
                    }
                    Ok(ready)
                }
                Err(error) => Err(error),
            };
            *state = State::Finished(result);
        }
        let State::Finished(result) = &*state else {
            unreachable!()
        };
        result.as_ref().cloned().map(Some).map_err(Clone::clone)
    }
}
