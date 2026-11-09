//! Guest procedure table.
//!
//! [`register`] assigns each renderer call a host address before the
//! host-function table is sealed. `nvnDeviceGetProcAddress` ignores the device
//! pointer. An unknown name returns no address.
//!
//! Submit, present, and finish reach the in-process renderer only after the
//! device is a discrete Radeon RX 9070 XT on amdgpu. Integrated graphics are
//! refused before any of those calls are registered. Opening that GPU is the
//! desktop's step; this module does not do it.

mod abi;
mod address;
mod bind;
mod catalog;
mod drive;
mod error;
mod finish;
mod front;
mod gpu;
mod load;
mod prepare;
mod present;
mod probe;
mod reach;
mod space;
mod submit;
mod table;
mod translate;

pub use error::Error;
pub use gpu::{AMD, Gpu, KernelDriver, NAVI48, PciSlot, accept};
pub use load::GuestLoad;
pub use probe::{probe_target, read_target};
pub use table::{ProcAddress, proc_address};

pub use front::last_error;

/// Install the procedure table for `gpu` and publish the front end.
///
/// The first success stays installed. A later call, including one that names
/// a different device, does not replace it. `host` must still be open.
/// Registration fails, and installs nothing, when `gpu` is not the render target.
pub fn register(
    host: &host_cb::HostRegistry,
    gpu: Gpu,
    load: Box<dyn GuestLoad + Send>,
) -> Result<(), Error> {
    if front::installed() {
        return Ok(());
    }
    accept(&gpu)?;
    let table = bind::bind(host)?;
    let mut session = front::Front::new(gpu, load)?;
    session.table = table;
    front::publish(session);
    Ok(())
}
