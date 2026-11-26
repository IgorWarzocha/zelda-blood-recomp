//! Host notification list.
//!
//! Exclusive host locks live at their owners as `parking_lot::Mutex`.
//! One-time host initialisation uses `std::sync::Once`.

mod notifications;

pub use notifications::{Notifications, Subscription};
