//! Settings pages. The window thread feeds keyboard, mouse, and gamepad edges.

mod drive;
mod font;
pub(crate) mod hud_font;
mod layout;
mod model;
mod raster;

pub use drive::{Controls, apply};
pub use model::Menu;
pub use raster::paint;
