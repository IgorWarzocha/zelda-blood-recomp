//! `nn::time` ABI. `ClockSnapshot` is the public 0xD0-byte layout.

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SteadyClockTimePoint {
    pub value: i64,
    pub source: [u8; 16],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SystemClockContext {
    pub offset: i64,
    pub point: SteadyClockTimePoint,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CalendarTime {
    pub year: i16,
    pub month: i8,
    pub day: i8,
    pub hour: i8,
    pub minute: i8,
    pub second: i8,
    pub pad: i8,
}

impl Default for CalendarTime {
    fn default() -> Self {
        Self {
            year: 0,
            month: 0,
            day: 0,
            hour: 0,
            minute: 0,
            second: 0,
            pad: 0,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CalendarInfo {
    pub day_of_week: i32,
    pub day_of_year: i32,
    pub name: [u8; 8],
    pub dst: u8,
    pub pad: [u8; 3],
    pub utc_offset: i32,
}

impl Default for CalendarInfo {
    fn default() -> Self {
        Self {
            day_of_week: 0,
            day_of_year: 0,
            name: [0; 8],
            dst: 0,
            pad: [0; 3],
            utc_offset: 0,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClockSnapshot {
    pub user: SystemClockContext,
    pub network: SystemClockContext,
    pub user_time: i64,
    pub network_time: i64,
    pub user_calendar: CalendarTime,
    pub network_calendar: CalendarTime,
    pub user_info: CalendarInfo,
    pub network_info: CalendarInfo,
    pub steady: SteadyClockTimePoint,
    pub location: [u8; 0x24],
    pub automatic_correction: u8,
    pub clock_type: u8,
    pub pad: [u8; 2],
}

const _: () = {
    assert!(std::mem::size_of::<SteadyClockTimePoint>() == 0x18);
    assert!(std::mem::size_of::<CalendarTime>() == 8);
    assert!(std::mem::size_of::<CalendarInfo>() == 0x18);
    assert!(std::mem::size_of::<ClockSnapshot>() == 0xd0);
};
