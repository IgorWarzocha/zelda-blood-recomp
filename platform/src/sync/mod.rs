//! Locks, condition variables, and the helpers built on them.
//!
//! [`Mutex`] and [`Cond`] are the Linux futex objects from `linux.c`.
//! [`RMutex`], [`Once`], and [`Event`] follow `common.c` and are shared by
//! every host. [`Default`] is unlocked, with no kernel object yet.

mod cond;
mod event;
mod futex;
mod mutex;
mod notifications;
mod once;
mod rmutex;

pub use cond::Cond;
pub use event::{Event, EventReset};
pub use mutex::Mutex;
pub use notifications::{Notifications, Subscription};
pub use once::Once;
pub use rmutex::RMutex;
