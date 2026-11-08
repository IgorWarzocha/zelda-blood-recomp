use std::fs;

use crate::profile::DeviceProfile;
use crate::sections::Section;
use crate::settings::Settings;

#[test]
fn environment_beats_the_file_and_dkb_beats_totk() {
    let dir = std::env::temp_dir().join(format!("cfg-env-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("totk.ini");
    fs::write(&path, "volume = 10\nfps_limit = 30\n").unwrap();
    let mut settings = Settings::with_env(&[
        ("TOTK_VOLUME", "20"),
        ("DKB_VOLUME", "30"),
        ("TOTK_EMPTY", ""),
    ]);
    assert!(settings.load(&path).unwrap());
    assert_eq!(settings.get("TOTK_VOLUME").unwrap().as_deref(), Some("30"));
    assert_eq!(
        settings.get("TOTK_FPS_LIMIT").unwrap().as_deref(),
        Some("30")
    );
    assert_eq!(settings.get("TOTK_EMPTY").unwrap().as_deref(), Some(""));
    assert!(settings.from_env("TOTK_VOLUME").unwrap());
    assert!(!settings.is_set("TOTK_WINDOW_SIZE").unwrap());
    assert_eq!(settings.get("PLAIN").unwrap(), None);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn set_bumps_every_time_and_reset_skips_the_environment() {
    let mut settings = Settings::with_env(&[("TOTK_VOLUME", "1")]);
    settings.set("volume", "2").unwrap();
    assert_eq!(settings.version().unwrap(), 0);
    settings.set("TOTK_FPS_LIMIT", "40").unwrap();
    settings.set("TOTK_FPS_LIMIT", "40").unwrap();
    assert_eq!(settings.version().unwrap(), 2);
    assert_eq!(settings.reset(&["volume", "FPS_LIMIT"]).unwrap(), 1);
    assert_eq!(settings.get("TOTK_VOLUME").unwrap().as_deref(), Some("1"));
    assert_eq!(settings.get("TOTK_FPS_LIMIT").unwrap(), None);
}

#[test]
fn typed_reads_use_the_menu_default_when_the_text_does_not_parse() {
    let settings = Settings::with_env(&[]);
    assert_eq!(settings.value("TOTK_VK_PRESENT").unwrap(), "mailbox");
    assert_eq!(settings.boolean("TOTK_FULLSCREEN").unwrap(), false);
    assert_eq!(settings.int("TOTK_WINDOW_SIZE").unwrap(), 1920);
    assert_eq!(
        settings.meta("totk_fps_limit").unwrap().unwrap().key,
        "FPS_LIMIT"
    );
    assert_eq!(
        settings.ini_section("fps_limit").unwrap(),
        Some(Section::FrameRate)
    );
    assert_eq!(settings.meta_at(0).unwrap().unwrap().key, "FULLSCREEN");
    assert_eq!(settings.meta_at(10_000).unwrap(), None);
    assert!(settings.value("TOTK_NOT_A_ROW").is_err());
}

#[test]
fn a_bad_integer_falls_back_to_the_default_prefix() {
    let mut settings = Settings::with_env(&[]);
    settings.set("TOTK_SHARPNESS", "nope").unwrap();
    assert_eq!(settings.int("TOTK_SHARPNESS").unwrap(), 80);
    assert!((settings.double("TOTK_RUMBLE_CURVE").unwrap() - 0.6).abs() < 1e-9);
    settings.set("TOTK_FULLSCREEN", "1").unwrap();
    assert!(settings.boolean("TOTK_FULLSCREEN").unwrap());
}

#[test]
fn deck_output_stays_game_only_after_the_oot_set_is_registered() {
    let mut settings = Settings::with_env(&[("TOTK_DEVICE_PROFILE", "deck")]);
    assert_eq!(settings.device_profile().unwrap(), DeviceProfile::Deck);
    assert_eq!(
        settings.get("TOTK_OUTPUT_RES").unwrap().as_deref(),
        Some("1280x800")
    );
    let _ = crate::patches::PatchTable::with_sets(
        &settings,
        &[crate::patches::PatchSet {
            name: "oot_native1080",
            env: "TOTK_OUTPUT_RES",
            default_on: false,
        }],
        Some(1),
        &[],
        |_| None,
    )
    .unwrap();
    assert_eq!(
        settings.get("TOTK_OUTPUT_RES").unwrap().as_deref(),
        Some("game")
    );
    settings.set("TOTK_OUTPUT_RES", "1920x1080").unwrap();
    assert_eq!(
        settings.get("TOTK_OUTPUT_RES").unwrap().as_deref(),
        Some("1920x1080")
    );
}

#[test]
fn save_replaces_only_the_dirty_line() {
    let dir = std::env::temp_dir().join(format!("cfg-save-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("totk.ini");
    fs::write(&path, "# fps_limit = 60\nfps_limit = 30\n").unwrap();
    let mut settings = Settings::with_env(&[]);
    settings.load(&path).unwrap();
    settings.set("TOTK_FPS_LIMIT", "30").unwrap();
    settings.save_to(&path).unwrap();
    assert_eq!(
        fs::read(&path).unwrap(),
        b"# fps_limit = 60\nfps_limit = 30\n"
    );
    settings.set("TOTK_FPS_LIMIT", "40").unwrap();
    settings.save_to(&path).unwrap();
    assert_eq!(
        fs::read(&path).unwrap(),
        b"# fps_limit = 60\nfps_limit = 40\n"
    );
    assert!(settings.last_save_ok().unwrap());
    let _ = fs::remove_dir_all(&dir);
}
