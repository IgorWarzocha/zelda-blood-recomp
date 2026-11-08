//! Installed front end: the accepted GPU, the recordings, and the renderer.
//!
//! Guest procedure pointers cannot carry this state. [`publish`] installs one
//! front end for the process, which is the lifetime `nvn_procs_register` has.
//! The first successful registration stays; a later call does not replace it.

use std::collections::HashMap;
use std::sync::Mutex;

use crate::record::Op;
use crate::recording::Recordings;

use super::error::Error;
use super::gpu::{accept, Gpu};
use super::load::GuestLoad;
use super::table::Table;

static FRONT: Mutex<Option<Front>> = Mutex::new(None);
static LAST: Mutex<Option<Error>> = Mutex::new(None);

pub(crate) struct Front {
    pub(crate) gpu: Gpu,
    pub(crate) recordings: Recordings,
    pub(crate) backend: vk::Backend,
    pub(crate) load: Box<dyn GuestLoad + Send>,
    pub(crate) table: Table,
    pub(crate) queues: HashMap<u64, u64>,
    pub(crate) unreplayed: Vec<Op>,
}

impl Front {
    pub(crate) fn new(gpu: Gpu, load: Box<dyn GuestLoad + Send>) -> Result<Self, Error> {
        accept(&gpu)?;
        Ok(Self {
            gpu,
            recordings: Recordings::new(),
            backend: vk::Backend::new(),
            load,
            table: Table::from_pairs(Vec::new()),
            queues: HashMap::new(),
            unreplayed: Vec::new(),
        })
    }
}

pub(crate) fn publish(front: Front) {
    let mut guard = lock(&FRONT);
    if guard.is_none() {
        *guard = Some(front);
    }
}

pub(crate) fn installed() -> bool {
    lock(&FRONT).is_some()
}

pub(crate) fn with_front<T>(body: impl FnOnce(&mut Front) -> T) -> Result<T, Error> {
    let mut guard = lock(&FRONT);
    let Some(front) = guard.as_mut() else {
        return Err(Error::TableAbsent);
    };
    Ok(body(front))
}

pub(crate) fn note(err: Error) {
    *lock(&LAST) = Some(err);
}

pub(crate) fn clear_error() {
    *lock(&LAST) = None;
}

/// Record a guest procedure's result. A success clears the previous error.
pub(crate) fn call_result(result: Result<(), Error>) {
    match result {
        Ok(()) => clear_error(),
        Err(err) => note(err),
    }
}

/// Last guest procedure error. A later successful call clears it.
pub fn last_error() -> Option<Error> {
    *lock(&LAST)
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poison| poison.into_inner())
}
