//! Map, schedule, then enter `nn::init::Start`.

use rt_module::{LoadedModule, SymbolTable};

use crate::enter;
use crate::error::Error;
use crate::map;
use crate::plan::Plan;
use crate::report::Progress;
use crate::schedule;

/// Place the sealed images, admit the main thread, and call Start.
///
/// Mapping and scheduling stay recorded on `progress` even when execution stops.
/// Reaching an entry address is not evidence that the game executed a frame.
pub fn run(
    loaded: &[LoadedModule],
    symbols: &SymbolTable,
    progress: &mut Progress,
) -> Result<(), Error> {
    let plan = Plan::from_loaded(loaded, symbols).map_err(Error::Boot)?;
    let space = map::map_modules(loaded)?;
    progress.mapped = true;
    let mut scheduled = schedule::schedule(&space)?;
    progress.scheduled = true;
    progress.handle = scheduled.handle;
    let start = plan.start;
    let mut bodies = vec![(start, crate::lifted::enter as cpu::GuestFn)];
    bodies.extend(crate::lifted::required(crate::lifted::enter));
    let outcome = enter::enter(&space, &mut scheduled, plan, &bodies).map_err(Error::Boot)?;
    progress.inits_done = outcome.inits_done;
    progress.nnmain_entered = outcome.nnmain_entered;
    Err(Error::Boot(outcome.fault))
}
