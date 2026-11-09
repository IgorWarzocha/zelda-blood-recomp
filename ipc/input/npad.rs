//! Npad style and state replies from `runtime/ov_input.c`.

use crate::Error;

pub const STYLE_FULL_KEY: u32 = 1;
pub const STYLE_HANDHELD: u32 = 2;
pub const ATTR_CONNECTED: u32 = 1;
pub const HANDHELD_PAD_ID: u32 = 0x20;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NpadState {
    pub sampling: i64,
    pub buttons: u64,
    pub lx: i32,
    pub ly: i32,
    pub rx: i32,
    pub ry: i32,
    pub attributes: u32,
    pub pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ControllerSupportResult {
    pub players: i8,
    pub pad: [u8; 3],
    pub selected: u32,
}

const _: () = {
    assert!(std::mem::size_of::<NpadState>() == 40);
    assert!(std::mem::size_of::<ControllerSupportResult>() == 8);
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Axes {
    pub buttons: u64,
    pub lx: i32,
    pub ly: i32,
    pub rx: i32,
    pub ry: i32,
}

pub struct Npad {
    handheld: bool,
    styles: u32,
    enabled: bool,
    allowed: bool,
    sample: i64,
    axes: Axes,
}

impl Npad {
    pub fn install(handheld: bool) -> Self {
        Self {
            handheld,
            styles: STYLE_FULL_KEY,
            enabled: false,
            allowed: true,
            sample: 0,
            axes: Axes::default(),
        }
    }

    pub fn set_axes(&mut self, axes: Axes) {
        self.axes = axes;
    }

    fn pad_id(&self) -> u32 {
        if self.handheld { HANDHELD_PAD_ID } else { 0 }
    }

    fn pad_style(&self) -> u32 {
        if self.handheld {
            STYLE_HANDHELD
        } else {
            STYLE_FULL_KEY
        }
    }

    pub fn initialize(&mut self) {
        self.enabled = true;
    }

    pub fn set_supported_ids(&mut self, ids: Option<&[u32]>, count: usize) -> Result<(), Error> {
        if count > 10 || (ids.is_none() && count > 0) {
            return Err(Error::Fatal(
                "nn::hid::SetSupportedNpadIdType: invalid id list",
            ));
        }
        let ids = ids.unwrap_or(&[]);
        self.allowed = ids.iter().take(count).any(|id| *id == self.pad_id());
        Ok(())
    }

    pub fn set_supported_styles(&mut self, styles: u32) {
        self.styles = styles;
    }

    pub fn style_set(&self, id: u32) -> u32 {
        if self.enabled && self.allowed && id == self.pad_id() {
            self.styles & self.pad_style()
        } else {
            0
        }
    }

    /// `want` is the overload's style. Joy-Con overloads pass 0 and stay disconnected.
    pub fn states(&mut self, max: i32, id: u32, want: u32) -> Result<(u64, NpadState), Error> {
        if max <= 0 {
            return Ok((0, NpadState::default()));
        }
        self.sample += 1;
        let mut state = NpadState {
            sampling: self.sample,
            ..NpadState::default()
        };
        let live = want != 0
            && self.enabled
            && self.allowed
            && id == self.pad_id()
            && want == self.pad_style()
            && self.styles & want != 0;
        if live {
            state.attributes = ATTR_CONNECTED;
            state.buttons = self.axes.buttons;
            state.lx = self.axes.lx;
            state.ly = self.axes.ly;
            state.rx = self.axes.rx;
            state.ry = self.axes.ry;
        }
        Ok((1, state))
    }

    pub fn hold_type(&self, kind: i32) -> Result<(), Error> {
        if !(0..=1).contains(&kind) {
            return Err(Error::Fatal(
                "nn::hid::SetNpadJoyHoldType: invalid hold type",
            ));
        }
        Ok(())
    }

    pub fn disconnect(&mut self, id: u32) {
        if id == self.pad_id() {
            self.allowed = false;
        }
    }

    pub fn controller_support(&self) -> ControllerSupportResult {
        ControllerSupportResult {
            players: 1,
            pad: [0; 3],
            selected: self.pad_id(),
        }
    }

    pub fn joy_assignment() -> u64 {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn docked_full_key_and_joycon_stay_apart() {
        let mut npad = Npad::install(false);
        assert_eq!(npad.style_set(0), 0);
        npad.initialize();
        npad.set_axes(Axes {
            buttons: 1,
            lx: 2,
            ly: 3,
            rx: 4,
            ry: 5,
        });
        assert_eq!(npad.style_set(0), STYLE_FULL_KEY);
        let (count, state) = npad.states(1, 0, STYLE_FULL_KEY).unwrap();
        assert_eq!(count, 1);
        assert_eq!(state.attributes, ATTR_CONNECTED);
        assert_eq!(state.buttons, 1);
        let (_, joy) = npad.states(1, 0, 0).unwrap();
        assert_eq!(joy.attributes, 0);
        assert_eq!(npad.states(0, 0, STYLE_FULL_KEY).unwrap().0, 0);
        npad.disconnect(0);
        assert_eq!(npad.style_set(0), 0);
    }

    #[test]
    fn handheld_uses_id_0x20() {
        let mut npad = Npad::install(true);
        npad.initialize();
        assert_eq!(npad.style_set(HANDHELD_PAD_ID), 0);
        npad.set_supported_styles(STYLE_HANDHELD);
        assert_eq!(npad.style_set(0), 0);
        assert_eq!(npad.style_set(HANDHELD_PAD_ID), STYLE_HANDHELD);
        assert_eq!(npad.controller_support().selected, HANDHELD_PAD_ID);
        assert!(npad.hold_type(2).is_err());
    }
}
