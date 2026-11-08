use crate::frame_rate::{FrameStep, WorldClock};
use crate::patches::{PatchSet, PatchTable};
use crate::settings::Settings;

fn sets() -> [PatchSet; 3] {
    [
        PatchSet {
            name: "fps60",
            env: "TOTK_FPS60",
            default_on: true,
        },
        PatchSet {
            name: "realtime",
            env: "TOTK_REALTIME",
            default_on: false,
        },
        PatchSet {
            name: "cloth",
            env: "TOTK_CLOTH_REALTIME",
            default_on: false,
        },
    ]
}

fn open(env: &[(&str, &str)]) -> (Settings, PatchTable) {
    let settings = Settings::with_env(env);
    let table = PatchTable::with_sets(&settings, &sets(), Some(8), &[], |_| None).unwrap();
    (settings, table)
}

#[test]
fn thirty_turns_fps60_off() {
    let (settings, mut table) = open(&[("TOTK_FPS_LIMIT", "30")]);
    let mut step = FrameStep::init(&settings, &mut table).unwrap();
    assert!(step.realtime().unwrap());
    assert!(!table.enabled(table.id("fps60").unwrap().unwrap()).unwrap());
    assert_eq!(step.cap_ns().unwrap(), (1e9 / 30.0 + 0.5) as u64);
}

#[test]
fn without_realtime_the_overlay_stops_at_sixty_and_cloth_goes_off() {
    let (settings, mut table) = open(&[("TOTK_FPS_LIMIT", "120"), ("TOTK_REALTIME", "0")]);
    let mut step = FrameStep::init(&settings, &mut table).unwrap();
    assert!(!step.realtime().unwrap());
    assert!(!table.enabled(table.id("cloth").unwrap().unwrap()).unwrap());
    assert_eq!(step.limit_hz().unwrap(), 60.0);
    assert_eq!(step.cap_ns().unwrap(), (1e9 / 120.0 + 0.5) as u64);
}

#[test]
fn display_uses_the_monitor_when_the_step_is_on() {
    let (settings, mut table) = open(&[("TOTK_FPS_LIMIT", "display")]);
    let mut step = FrameStep::init(&settings, &mut table).unwrap();
    assert_eq!(step.limit_hz().unwrap(), 60.0);
    step.set_monitor_hz(Some(144.0));
    assert_eq!(step.cap_ns().unwrap(), (1e9 / 144.0 + 0.5) as u64);
    assert_eq!(step.limit_hz().unwrap(), 144.0);
}

#[test]
fn the_average_resets_on_a_gap_and_the_clock_starts_at_the_first_present() {
    let (settings, mut table) = open(&[]);
    let mut step = FrameStep::init(&settings, &mut table).unwrap();
    step.on_present(1_000_000_000, 1).unwrap();
    assert_eq!(step.world_clock().unwrap(), WorldClock::Running(0));
    step.on_present(1_016_666_667, 1).unwrap();
    step.on_present(1_033_333_334, 1).unwrap();
    let before = step.world_clock().unwrap();
    assert!(matches!(before, WorldClock::Running(us) if us > 0));
    step.on_present(1_033_333_334 + 500_000_000, 1).unwrap();
    assert_eq!(step.world_clock().unwrap(), before);
    assert!(step.ticks().unwrap() >= 1);
}

#[test]
fn a_totk_build_waits_until_the_player_leaves_the_origin() {
    let (settings, mut table) = open(&[]);
    let mut step = FrameStep::with_game_version(&settings, &mut table, 121).unwrap();
    step.on_present(1_000_000_000, 1).unwrap();
    assert_eq!(step.world_clock().unwrap(), WorldClock::BeforeLoad);
    step.observe_player(Some([0.2, 1.0, 0.2]));
    step.on_present(1_016_000_000, 1).unwrap();
    assert_eq!(step.world_clock().unwrap(), WorldClock::BeforeLoad);
    step.observe_player(Some([3.0, 0.0, 0.0]));
    step.on_present(1_032_000_000, 1).unwrap();
    assert_eq!(step.world_clock().unwrap(), WorldClock::Running(0));
}
