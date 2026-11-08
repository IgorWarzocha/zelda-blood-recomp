//! `nn::oe` operation mode, focus, balance, and display version.

use std::time::Instant;

use crate::Error;

/// Reported values match the C override: handheld is 0, docked is 1.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OperationMode {
    Handheld,
    Docked,
}

impl OperationMode {
    pub fn parse(text: &str) -> Result<Self, Error> {
        match text {
            "handheld" => Ok(Self::Handheld),
            "docked" => Ok(Self::Docked),
            _ => Err(Error::Fatal("TOTK_OPERATION_MODE must be docked or handheld")),
        }
    }

    pub const fn reported(self) -> u64 {
        match self { Self::Handheld => 0, Self::Docked => 1 }
    }

    pub const fn handheld(self) -> bool {
        matches!(self, Self::Handheld)
    }
}

/// `nn::oe::FocusState`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i32)]
pub enum FocusState {
    InFocus = 1,
    OutOfFocus = 2,
}

pub struct Oe {
    mode: OperationMode,
    assume_focus: bool,
    focus: FocusState,
    focus_mode: i32,
    balance: [f32; 2],
    started: Instant,
}

impl Oe {
    pub fn install(mode: OperationMode, assume_focus: bool) -> Self {
        Self {
            mode,
            assume_focus,
            focus: FocusState::InFocus,
            focus_mode: 0,
            balance: [1.0, 1.0],
            started: Instant::now(),
        }
    }

    pub fn operation_mode(&self) -> u64 {
        self.mode.reported()
    }

    pub fn performance_mode(&self) -> u64 {
        self.mode.reported()
    }

    pub fn mode(&self) -> OperationMode {
        self.mode
    }

    pub fn set_focus_handling(&mut self, mode: i32) -> Result<(), Error> {
        if !(0..=3).contains(&mode) {
            return Err(Error::Fatal("nn::oe::SetFocusHandlingMode: unknown mode"));
        }
        self.focus_mode = mode;
        Ok(())
    }

    pub fn focus_handling(&self) -> i32 {
        self.focus_mode
    }

    pub fn focus_state(&self) -> FocusState {
        self.focus
    }

    /// `TOTK_ASSUME_FOCUS` is read on every change, same as the C override.
    pub fn set_focus(&mut self, in_focus: bool, assume_focus: bool) {
        self.assume_focus = assume_focus;
        self.focus = if in_focus || assume_focus {
            FocusState::InFocus
        } else {
            FocusState::OutOfFocus
        };
    }

    pub fn assume_focus(&self) -> bool {
        self.assume_focus
    }

    pub fn set_balance(&mut self, left: f32, right: f32) -> Result<(), Error> {
        if !(left >= 0.0 && left <= 1.0 && right >= 0.0 && right <= 1.0) {
            return Err(Error::Fatal("nn::oe::SetExpectedVolumeBalance: balance out of range"));
        }
        self.balance = [left, right];
        Ok(())
    }

    pub fn balance(&self) -> [f32; 2] {
        self.balance
    }

    pub fn active_nanos(&self) -> u64 {
        self.started.elapsed().as_nanos() as u64
    }

    /// 16 bytes. Empty configuration is `"unknown"`. 16 or more bytes stops.
    pub fn display_version(has_out: bool, configured: Option<&str>) -> Result<[u8; 16], Error> {
        if !has_out {
            return Err(Error::Fatal("oe: display version needs a destination and at most 15 bytes"));
        }
        let version = configured.filter(|text| !text.is_empty()).unwrap_or("unknown");
        if version.len() >= 16 {
            return Err(Error::Fatal("oe: display version needs a destination and at most 15 bytes"));
        }
        let mut out = [0u8; 16];
        out[..version.len()].copy_from_slice(version.as_bytes());
        Ok(out)
    }

    /// `GetCurrentGraphicsScale`. The host reports the highest level.
    pub fn graphics_scale() -> u64 {
        2
    }

    pub fn launch_parameter(size: Option<&mut u64>) -> u64 {
        if let Some(size) = size {
            *size = 0;
        }
        0
    }

    pub fn set_performance_configuration(mode: i32) -> Result<(), Error> {
        if !(0..=1).contains(&mode) {
            return Err(Error::Fatal("nn::oe::SetPerformanceConfiguration: invalid mode"));
        }
        Ok(())
    }

    pub fn set_cpu_boost(mode: i32) -> Result<(), Error> {
        if !(0..=2).contains(&mode) {
            return Err(Error::Fatal("nn::oe::SetCpuBoostMode: unknown mode"));
        }
        Ok(())
    }
}

/// Previous program index when the process was not started from `ExecuteProgram`.
pub fn previous_program_index() -> i64 {
    -1
}

pub fn applet_resource_user_id() -> u64 {
    1
}

pub fn addon_count() -> u64 {
    0
}

pub fn list_addon(offset: i32, count: i32) -> Result<u64, Error> {
    if offset < 0 || count < 0 {
        return Err(Error::Fatal("aoc: ListAddOnContent range"));
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mode_focus_and_version_match_the_c_replies() {
        assert_eq!(OperationMode::parse("docked").unwrap().reported(), 1);
        assert_eq!(OperationMode::parse("handheld").unwrap().reported(), 0);
        assert!(OperationMode::parse("table").is_err());
        let mut oe = Oe::install(OperationMode::Docked, true);
        oe.set_focus_handling(2).unwrap();
        assert_eq!(oe.focus_handling(), 2);
        assert_eq!(oe.operation_mode(), 1);
        assert_eq!(oe.performance_mode(), 1);
        oe.set_focus(false, true);
        assert_eq!(oe.focus_state(), FocusState::InFocus);
        oe.set_focus(false, false);
        assert_eq!(oe.focus_state(), FocusState::OutOfFocus);
        assert!(oe.set_balance(f32::NAN, 1.0).is_err());
        oe.set_balance(0.25, 0.5).unwrap();
        assert_eq!(oe.balance(), [0.25, 0.5]);
        assert_eq!(&Oe::display_version(true, None).unwrap()[..7], b"unknown");
        assert!(Oe::display_version(true, Some("1234567890123456")).is_err());
        assert_eq!(Oe::graphics_scale(), 2);
        assert_eq!(previous_program_index(), -1);
        assert_eq!(applet_resource_user_id(), 1);
        assert_eq!(addon_count(), 0);
        assert!(list_addon(-1, 0).is_err());
    }
}
