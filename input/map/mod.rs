//! Window-free bindings from platform-neutral key and pad ids to Switch actions.
//!
//! SDL scancodes are translated in [`crate::keyboard`].

mod action;
mod bind;
mod bits;
mod defaults;
mod edit;
mod eval;
mod gate;
mod key;
mod line;
mod model;
mod pad;
mod remap;

pub use action::{Action, action_from_name, action_name};
pub use bind::{bind, configure};
pub use bits::{NpadButtons, Stick, StickSide};
pub use defaults::{defaults, reset};
pub use edit::{keys_of, pads_of};
pub use eval::{key_buttons, mouse_stick, pad_buttons, pad_stick, stick_from_keys};
pub use gate::{menu_gate, overlay_gate};
pub use key::{KEY_COUNT, KeyId, key_from_name, key_name};
pub use line::bind_line;
pub use model::{BINDING_MAX, ChordLatch, InputMap, KeyBinding, PAD_BINDING_MAX, PadBinding};
pub use pad::{
    PAD_COUNT, PAD_LAYOUT_COUNT, PadFaceLabel, PadId, PadLayout, pad_from_name, pad_layout_pick,
    pad_name,
};
pub use remap::{set_key, set_pad};

const _: () = assert!(KeyId::GRAVE.raw() as usize + 1 == KEY_COUNT);
const _: () = assert!(PadId::RPADDLE2.raw() as usize + 1 == PAD_COUNT);
const _: () = assert!(Action::StickRDown as u8 as usize + 1 == Action::COUNT);
