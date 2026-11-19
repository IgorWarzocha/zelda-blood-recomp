//! SDL publishes real focus into the shared OE state, without guest-thread TLS.

use std::sync::{Arc, Mutex, OnceLock, Weak};

use input::{Focus, GameWindow, Presenter};

use crate::{fault::BootFault, system_calls::State};

static SYSTEM: OnceLock<Weak<Mutex<State>>> = OnceLock::new();
static FAILURE: OnceLock<Mutex<Option<String>>> = OnceLock::new();

pub(crate) fn bind_system(system: Arc<Mutex<State>>) -> Result<(), BootFault> {
    SYSTEM
        .set(Arc::downgrade(&system))
        .map_err(|_| fault("presentation system state already bound"))?;
    GameWindow::attached().set_presenter(Presenter {
        focus: changed,
        ..Presenter::default()
    });
    if let Some(focus) = GameWindow::attached().focus() {
        changed(focus);
    }
    check().map_err(fault)
}

fn changed(focus: Focus) {
    let Some(system) = SYSTEM.get().and_then(Weak::upgrade) else {
        return;
    };
    let result = system
        .lock()
        .map_err(|_| "OE focus state lock poisoned".to_string())
        .and_then(|mut state| {
            state
                .set_focus(focus == Focus::In)
                .map_err(|error| error.to_string())
        });
    if let Err(error) = result {
        eprintln!("presentation: {error}");
        if let Ok(mut failure) = FAILURE.get_or_init(|| Mutex::new(None)).lock() {
            if failure.is_none() {
                *failure = Some(error);
            }
        }
    }
}

pub(crate) fn check() -> Result<(), String> {
    let failure = FAILURE
        .get_or_init(|| Mutex::new(None))
        .lock()
        .map_err(|_| "focus failure lock poisoned".to_string())?;
    match &*failure {
        Some(error) => Err(error.clone()),
        None => Ok(()),
    }
}

fn fault(detail: impl Into<String>) -> BootFault {
    BootFault::Graphics {
        detail: detail.into(),
    }
}
