use crate::patches::{ImageWord, PatchPage, PatchSet, PatchTable};
use crate::settings::Settings;

#[test]
fn page_slots_stay_ordered() {
    assert!(PatchPage::FRAME_RATIO < PatchPage::FRAME_SECONDS);
    assert_eq!(PatchPage::FOV_FACTOR, PatchPage::ASPECT + 4);
    assert!(PatchPage::FOV_FACTOR + 4 <= PatchPage::BYTES);
}

#[test]
fn empty_build_has_no_sets_and_a_bad_word_is_an_error() {
    let settings = Settings::with_env(&[]);
    let table = PatchTable::init(&settings).unwrap();
    assert_eq!(table.id("fps60").unwrap(), None);
    assert_eq!(table.page().unwrap(), None);
    let word = ImageWord {
        address: 0x1000,
        original: 0x11,
        replacement: 0x22,
    };
    let err = PatchTable::with_sets(&settings, &[], None, &[word], |_| Some(0)).unwrap_err();
    assert_eq!(err, crate::Error::ImageConflict { address: 0x1000 });
    let missing = PatchTable::with_sets(
        &settings,
        &[PatchSet {
            name: "fps60",
            env: "TOTK_FPS60",
            default_on: true,
        }],
        None,
        &[],
        |_| None,
    );
    assert_eq!(missing.unwrap_err(), crate::Error::NoPatchPage);
}

#[test]
fn menu_row_env_and_default_choose_the_flag() {
    let settings = Settings::with_env(&[("TOTK_REALTIME", "0"), ("TOTK_PLAIN", "1")]);
    let sets = [
        PatchSet {
            name: "realtime",
            env: "TOTK_REALTIME",
            default_on: true,
        },
        PatchSet {
            name: "plain",
            env: "TOTK_PLAIN",
            default_on: false,
        },
        PatchSet {
            name: "fallback",
            env: "TOTK_MISSING",
            default_on: true,
        },
    ];
    let mut table = PatchTable::with_sets(&settings, &sets, Some(0x2000), &[], |_| None).unwrap();
    let realtime = table.id("realtime").unwrap().unwrap();
    assert!(!table.enabled(realtime).unwrap());
    assert!(table.enabled(table.id("plain").unwrap().unwrap()).unwrap());
    assert!(table
        .enabled(table.id("fallback").unwrap().unwrap())
        .unwrap());
    table.switch(realtime, true).unwrap();
    assert!(table.enabled(realtime).unwrap());
    table.disable(table.id("plain").unwrap().unwrap()).unwrap();
    assert!(!table.enabled(table.id("plain").unwrap().unwrap()).unwrap());
}
