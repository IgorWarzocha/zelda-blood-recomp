//! Keep a detached native recording at its original queue point until its
//! driver executables arrive. Reused list variants share the compiled program.
use super::*;

pub(in crate::graphics::guest_commands) struct Pending(Mutex<State>);

enum State {
    Recording(Option<nvn::Recording>, Option<usize>),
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
            State::Finished(Ok(program)) => program.refers_to(query),
            State::Finished(Err(_)) => false,
        })
    }

    pub(super) fn new(recording: nvn::Recording) -> Self {
        Self(Mutex::new(State::Recording(Some(recording), None)))
    }

    pub(in crate::graphics::guest_commands) fn poll(
        &self,
        device: &nvn::Device,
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
                    let program = device.finish(recording.take().unwrap()).map_err(fault);
                    if let (Some(pso), Ok(program)) = (*blocker, &program) {
                        platform::frame_trace::event(
                            "nvn_graphics_pso",
                            format_args!(
                                "phase=issue_ready cut={cut} pso={pso} program={}",
                                program.lifetime_key().0,
                            ),
                        );
                    }
                    *state = State::Finished(program);
                }
                Err(error) => *state = State::Finished(Err(fault(error))),
            }
        }
        let State::Finished(result) = &*state else {
            unreachable!()
        };
        result
            .as_ref()
            .map_err(Clone::clone)?
            .prepared()
            .map_err(fault)
    }
}
