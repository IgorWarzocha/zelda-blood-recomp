//! Keyboard, mouse, and gamepad edges for the open menu.

use cfg::Settings;

use super::layout::{self, contains};
use super::model::{Action, Menu, Row};

#[derive(Clone, Copy, Debug, Default)]
pub struct Controls {
    pub toggle_menu: bool,
    pub cancel: bool,
    pub overlay: bool,
    pub up: bool,
    pub down: bool,
    pub left: bool,
    pub right: bool,
    pub accept: bool,
    pub tab_next: bool,
    pub tab_prev: bool,
    pub click: bool,
    pub pointer: (f32, f32),
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Effects {
    pub save: bool,
    pub apply_window: bool,
    pub perf_start: bool,
    pub perf_stop: bool,
    pub quit: bool,
}

pub fn apply(menu: &mut Menu, settings: &mut Settings, controls: &Controls) -> Effects {
    let mut effects = Effects::default();
    if controls.toggle_menu {
        menu.open = !menu.open;
        menu.cursor = 0;
    }
    if controls.overlay {
        cycle_overlay(settings, &mut effects);
    }
    if !menu.open {
        return effects;
    }
    if controls.cancel {
        menu.open = false;
        return effects;
    }
    if controls.tab_next || controls.tab_prev {
        let count = Menu::tabs().len() as i32;
        let step = if controls.tab_next { 1 } else { -1 };
        menu.tab = (menu.tab as i32 + step).rem_euclid(count) as usize;
        menu.cursor = 0;
        return effects;
    }
    if controls.click {
        click(menu, settings, controls.pointer, &mut effects);
        return effects;
    }
    menu.clamp_cursor();
    if controls.up && menu.cursor > 0 {
        menu.cursor -= 1;
    }
    if controls.down {
        menu.cursor += 1;
        menu.clamp_cursor();
    }
    let step = i32::from(controls.right || controls.accept) - i32::from(controls.left);
    if step != 0 {
        activate(menu, settings, step, &mut effects);
    }
    effects
}

fn click(menu: &mut Menu, settings: &mut Settings, pointer: (f32, f32), effects: &mut Effects) {
    for (index, _) in Menu::tabs().iter().enumerate() {
        if contains(layout::tab_rect(index), pointer) {
            menu.tab = index;
            menu.cursor = 0;
            return;
        }
    }
    let rows = menu.rows();
    for index in 0..rows.len() {
        if contains(layout::row_rect(index, menu.width), pointer) {
            menu.cursor = index;
            activate(menu, settings, 1, effects);
            return;
        }
    }
}

fn activate(menu: &mut Menu, settings: &mut Settings, step: i32, effects: &mut Effects) {
    let Some(row) = menu.rows().get(menu.cursor).copied() else {
        return;
    };
    match row {
        Row::Action { action, .. } => run_action(menu, action, effects),
        Row::Setting { key, .. } => {
            if step_setting(settings, key, step) {
                effects.save = true;
                effects.apply_window = matches!(key, "FULLSCREEN" | "WINDOW_SIZE");
            }
        }
    }
}

fn run_action(menu: &mut Menu, action: Action, effects: &mut Effects) {
    match action {
        Action::PerfStart => effects.perf_start = true,
        Action::PerfStop => effects.perf_stop = true,
        Action::Continue => menu.open = false,
        Action::Quit => {
            menu.open = false;
            effects.quit = true;
        }
    }
}

fn cycle_overlay(settings: &mut Settings, effects: &mut Effects) {
    let next = match settings
        .value("TOTK_PERF_OVERLAY")
        .unwrap_or_default()
        .as_str()
    {
        "off" => "fps",
        "fps" => "full",
        _ => "off",
    };
    if settings.set("TOTK_PERF_OVERLAY", next).is_ok() {
        effects.save = true;
    }
}

fn step_setting(settings: &mut Settings, key: &str, step: i32) -> bool {
    if settings.from_env(&format!("TOTK_{key}")).unwrap_or(true) {
        return false;
    }
    let Ok(meta) = settings.meta(key) else {
        return false;
    };
    let Some(meta) = meta else { return false };
    let Ok(current) = settings.value(&format!("TOTK_{key}")) else {
        return false;
    };
    let values = meta.values.or(match key {
        "WINDOW_SIZE" | "OUTPUT_RES" => Some("1280x720|1366x768|1600x900|1920x1080|2560x1440"),
        _ => None,
    });
    let Some(next) = stepped(values, &current, step) else {
        return false;
    };
    settings.set(&format!("TOTK_{key}"), &next).is_ok()
}

fn stepped(values: Option<&str>, current: &str, step: i32) -> Option<String> {
    let spec = values?;
    if let Some((lo, hi)) = spec.split_once("..") {
        let lo: f64 = lo.parse().ok()?;
        let hi: f64 = hi.parse().ok()?;
        let now: f64 = current.parse().ok()?;
        let delta = if spec.contains('.') { 0.1 } else { 1.0 };
        let next = (now + f64::from(step) * delta).clamp(lo, hi);
        if spec.contains('.') {
            return Some(format!("{next:.1}"));
        }
        return Some(format!("{}", next as i32));
    }
    let choices: Vec<&str> = spec.split('|').filter(|item| !item.is_empty()).collect();
    if choices.is_empty() {
        return None;
    }
    let index = choices
        .iter()
        .position(|item| *item == current)
        .unwrap_or(0) as i32;
    let next = (index + step).rem_euclid(choices.len() as i32) as usize;
    Some(choices[next].to_string())
}
