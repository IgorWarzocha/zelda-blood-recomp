//! Process session ownership; window input and completed-frame callbacks share it.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};

static SCENE_CONSUMER: AtomicBool = AtomicBool::new(false);

/// Publish only after native renderer configuration validated its enabled
/// device prerequisites and actual FSR assets. Scene admission remains strict.
pub fn register_scene_consumer() {
    SCENE_CONSUMER.store(true, Ordering::Release);
}

pub(crate) fn scene_consumer_registered() -> bool {
    SCENE_CONSUMER.load(Ordering::Acquire)
}

use crate::{Error, OverlayFrame, PresentSample, Session};

struct Runtime {
    session: Option<Session>,
    failure: Option<Error>,
}

fn lock() -> Result<MutexGuard<'static, Runtime>, Error> {
    static RUNTIME: OnceLock<Mutex<Runtime>> = OnceLock::new();
    RUNTIME
        .get_or_init(|| {
            Mutex::new(Runtime {
                session: None,
                failure: None,
            })
        })
        .lock()
        .map_err(|_| Error::Poisoned)
}

pub(crate) fn install(session: Session) -> Result<(), Error> {
    let mut runtime = lock()?;
    if runtime.session.is_some() {
        return Err(Error::AlreadyInstalled);
    }
    runtime.session = Some(session);
    Ok(())
}

pub(crate) fn tick() {
    let result = (|| {
        let mut runtime = lock()?;
        if runtime.failure.is_some() {
            return Ok(());
        }
        let session = runtime.session.as_mut().ok_or(Error::NotInstalled)?;
        if let Err(error) = session.tick() {
            eprintln!("player: {error}");
            runtime.failure = Some(error);
        }
        Ok::<(), Error>(())
    })();
    if let Err(error) = result {
        eprintln!("player: {error}");
    }
}

fn with_session<T>(body: impl FnOnce(&mut Session) -> Result<T, Error>) -> Result<T, Error> {
    let mut runtime = lock()?;
    if let Some(error) = &runtime.failure {
        return Err(error.clone());
    }
    body(runtime.session.as_mut().ok_or(Error::NotInstalled)?)
}

pub fn prepare_frame() -> Result<Option<OverlayFrame>, Error> {
    with_session(|session| session.overlay_frame())
}

pub fn presented(sample: PresentSample) -> Result<(), Error> {
    with_session(|session| session.presented(sample))
}

/// Only the independent host presenter calls this after an accepted redraw.
/// This never advances guest presents, input frames or movie delivery.
pub fn overlay_presented() -> Result<(), Error> {
    with_session(|session| {
        session.overlay_presented();
        Ok(())
    })
}

/// Source is a monotonic decoder incarnation token, shared with movie_picture.
pub fn movie_state(source: u64, state: crate::MovieState) {
    let _ = with_session(|session| {
        session.movie_state(source, state);
        Ok(())
    });
}

/// Observe an actual distinct movie picture copied into the guest's image.
/// Telemetry is not allowed to fail a guest codec operation.
pub fn movie_picture(source: u64, sequence: u64, pts_ns: i64) {
    let _ = with_session(|session| {
        session.movie_picture(source, sequence, pts_ns);
        Ok(())
    });
}

pub fn validate_consumer() -> Result<(), Error> {
    with_session(|session| session.validate_consumer())
}
