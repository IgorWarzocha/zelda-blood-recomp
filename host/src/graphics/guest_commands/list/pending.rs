//! Keep a detached native recording at its original queue point until its
//! driver executables arrive. Reused list variants share the compiled program.
use super::*;

pub(in crate::graphics::guest_commands) struct Pending(Mutex<State>);

enum State {
    Recording(Option<nvn::Recording>),
    Finished(Result<nvn::Program, BootFault>),
}

impl Pending {
    pub(super) fn new(recording: nvn::Recording) -> Self {
        Self(Mutex::new(State::Recording(Some(recording))))
    }

    pub(in crate::graphics::guest_commands) fn poll(
        &self,
        device: &nvn::Device,
    ) -> Result<Option<nvn::Program>, BootFault> {
        let mut state = self
            .0
            .lock()
            .map_err(|_| fault("poisoned pending NVN program"))?;
        if let State::Recording(recording) = &mut *state {
            match recording.as_ref().unwrap().pipelines_ready() {
                Ok(false) => return Ok(None),
                Ok(true) => {
                    *state =
                        State::Finished(device.finish(recording.take().unwrap()).map_err(fault));
                }
                Err(error) => *state = State::Finished(Err(fault(error))),
            }
        }
        let State::Finished(result) = &*state else {
            unreachable!()
        };
        result.clone().map(Some)
    }
}
