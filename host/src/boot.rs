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
    process: enter::Process,
    progress: &mut Progress,
    parameters: Option<cfg::SceneParams>,
) -> Result<(), Error> {
    let plan = Plan::from_loaded(loaded, symbols).map_err(Error::Boot)?;
    map::install(&process.space, loaded)?;
    if let Some(parameters) = parameters {
        crate::resolution::publish(&process.space, loaded, parameters)?;
    }
    progress.mapped = true;
    let scheduled = schedule::schedule(&process.space)?;
    progress.scheduled = true;
    progress.handle = scheduled.handle;
    let outcome = enter::enter(scheduled, plan, process).map_err(Error::Boot)?;
    progress.inits_done = outcome.inits_done;
    progress.nnmain_entered = outcome.nnmain_entered;
    outcome.result.map_err(Error::Boot)
}
