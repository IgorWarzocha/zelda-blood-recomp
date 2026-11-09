use crate::error::Error;
use crate::patches::{PatchSet, PatchTable};
use crate::resolution::{Extent, Resolution};
use crate::settings::Settings;

fn sets(oot: bool) -> Vec<PatchSet> {
    let mut sets = vec![
        PatchSet {
            name: "output",
            env: "TOTK_PATCH_OUTPUT",
            default_on: false,
        },
        PatchSet {
            name: "scene",
            env: "TOTK_PATCH_SCENE",
            default_on: false,
        },
        PatchSet {
            name: "aspect",
            env: "TOTK_PATCH_ASPECT",
            default_on: false,
        },
        PatchSet {
            name: "fov",
            env: "TOTK_PATCH_FOV",
            default_on: false,
        },
    ];
    if oot {
        sets.push(PatchSet {
            name: "oot_native1080",
            env: "TOTK_OUTPUT_RES",
            default_on: false,
        });
    }
    sets
}

fn open(env: &[(&str, &str)], oot: bool) -> (Settings, PatchTable) {
    let settings = Settings::with_env(env);
    let table = PatchTable::with_sets(&settings, &sets(oot), Some(16), &[], |_| None).unwrap();
    (settings, table)
}

#[test]
fn shipped_frame_stays_on_the_game_sizes() {
    let (settings, mut table) = open(&[], false);
    let res = Resolution::init(&settings, &mut table).unwrap();
    let sizes = res.sizes().unwrap();
    assert_eq!(sizes.output.width, 1920);
    assert_eq!(
        sizes.scene,
        Extent {
            width: 1600,
            height: 900
        }
    );
    assert_eq!(res.heap_extra_kib().unwrap(), 0);
    assert!(!table.enabled(table.id("output").unwrap().unwrap()).unwrap());
}

#[test]
fn a_smaller_frame_turns_the_sets_on_without_a_heap() {
    let (settings, mut table) = open(&[("TOTK_OUTPUT_RES", "1280x720")], false);
    let res = Resolution::init(&settings, &mut table).unwrap();
    assert!(table.enabled(table.id("output").unwrap().unwrap()).unwrap());
    assert!(table.enabled(table.id("scene").unwrap().unwrap()).unwrap());
    assert!(!table.enabled(table.id("aspect").unwrap().unwrap()).unwrap());
    assert_eq!(res.sizes().unwrap().output.width, 1280);
    assert_eq!(res.heap_extra_kib().unwrap(), 0);
}

#[test]
fn a_larger_frame_waits_until_the_heap_table_is_served() {
    let (settings, mut table) = open(&[("TOTK_OUTPUT_RES", "2560x1440")], false);
    let mut res = Resolution::init(&settings, &mut table).unwrap();
    assert!(res.heap_extra_kib().unwrap() > 0);
    assert_eq!(res.sizes().unwrap().output.width, 1920);
    res.heapdef_served().unwrap();
    assert_eq!(res.sizes().unwrap().output.width, 2560);
    assert_eq!(res.page_scene()[1], 1200.0);
    assert!(table.enabled(table.id("scene").unwrap().unwrap()).unwrap());
    assert_eq!(res.heap_extra_bytes().unwrap() & 0x1f_ffff, 0);
}

#[test]
fn version_143_does_not_force_the_scene_set_at_five_sixths() {
    let (settings, mut table) = open(&[("TOTK_OUTPUT_RES", "2560x1440")], false);
    let mut res = Resolution::with_game_version(&settings, &mut table, 143).unwrap();
    res.heapdef_served().unwrap();
    assert!(!table.enabled(table.id("scene").unwrap().unwrap()).unwrap());
    assert!(table.enabled(table.id("output").unwrap().unwrap()).unwrap());
}

#[test]
fn wide_output_and_fov_switch_their_sets() {
    let (wide, mut table) = open(
        &[("TOTK_OUTPUT_RES", "3440x1440"), ("TOTK_FOV", "110")],
        false,
    );
    assert!(
        Resolution::wants_wide_overlay(
            Extent {
                width: 3440,
                height: 1440
            },
            &table
        )
        .unwrap()
    );
    assert!(Resolution::is_16x9(1366, 768).unwrap());
    let mut res = Resolution::init(&wide, &mut table).unwrap();
    res.heapdef_served().unwrap();
    assert!(table.enabled(table.id("aspect").unwrap().unwrap()).unwrap());
    assert!(res.page_aspect().unwrap() > 2.0);
    res.fov_live(&wide, &mut table).unwrap();
    assert!(table.enabled(table.id("fov").unwrap().unwrap()).unwrap());
    assert!((res.page_fov().unwrap() - 1.1).abs() < 1e-5);
    let back = Settings::with_env(&[("TOTK_FOV", "100")]);
    res.fov_live(&back, &mut table).unwrap();
    assert!(!table.enabled(table.id("fov").unwrap().unwrap()).unwrap());
}

#[test]
fn oot_accepts_game_or_1080_and_rejects_the_rest() {
    let (game, mut table) = open(&[("TOTK_OUTPUT_RES", "game")], true);
    let res = Resolution::init(&game, &mut table).unwrap();
    assert_eq!(res.sizes().unwrap().output.width, 0);
    assert!(
        !table
            .enabled(table.id("oot_native1080").unwrap().unwrap())
            .unwrap()
    );
    let (fhd, mut fhd_table) = open(&[("TOTK_OUTPUT_RES", "1920x1080")], true);
    let fhd_res = Resolution::init(&fhd, &mut fhd_table).unwrap();
    assert_eq!(fhd_res.sizes().unwrap().scene.width, 1920);
    let (bad, mut bad_table) = open(&[("TOTK_OUTPUT_RES", "1280x720")], true);
    assert_eq!(
        Resolution::init(&bad, &mut bad_table).unwrap_err(),
        Error::OutputRes
    );
}
