//! Settings pages. The window thread feeds keyboard, mouse, and gamepad edges.

mod drive;
mod font;
mod layout;
mod model;
mod raster;

pub use drive::{apply, Controls};
pub use model::Menu;
pub use raster::paint;
