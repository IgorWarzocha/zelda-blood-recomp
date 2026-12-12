//! Preparation-only runs own the full device and exclude gameplay.
use super::{BootFault, bootstrap, fault, native_backend::GuestDevice, native_window, startup};
use crate::args::PreparationInput;
use std::{
    collections::HashSet,
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};

pub(crate) fn prepare(
    profile: &Path,
    cancel: Option<PathBuf>,
    input: &PreparationInput,
) -> Result<bool, BootFault> {
    let policy = if platform::replay_cache_only() {
        if !matches!(input, PreparationInput::Retained(Some(_))) {
            return Err(fault(
                "cache-only pipeline verification requires an exact selection",
            ));
        }
        "cache-only"
    } else {
        "prepare"
    };
    // This guard outlives the device, its preparation cohorts and owned children.
    let _profile = crate::profile_owner::Lease::acquire(profile)?;
    let cache = profile.join("shader-cache");
    let selected = match input {
        PreparationInput::Retained(Some(path)) => {
            Some(read_selection(path, &cache.join("native-source"))?)
        }
        _ => None,
    };
    let _window = input::GameWindow::open();
    let mut guest = GuestDevice::open(&cache)?;
    let root = bootstrap::initialize(&mut guest, &cache, false)?;
    if let PreparationInput::Archive { romfs, main } = input {
        return startup::prepare(&mut guest, romfs, main.as_deref(), &cache, &root, cancel);
    }
    let selected = match selected {
        Some(Selection::Originals(sources)) => {
            return startup::prepare_selected_originals(&mut guest, &root, &sources, cancel);
        }
        Some(Selection::Retained { compute, graphics }) => Some((compute, graphics)),
        None => None,
    };
    if let PreparationInput::AuthoredShadow { main, romfs } = input {
        let target = shader_prep::authored::MainStaticShadow::load(main, romfs).map_err(fault)?;
        let mut screen = native_window::Screen::new("Preparing static depth pipelines", cancel);
        let result = super::authored_shadow::prepare_device(
            &mut guest,
            &root,
            romfs,
            &target,
            &mut screen,
            true,
        );
        let finished = screen.finish(&mut guest.renderer);
        let complete = result?;
        finished?;
        return Ok(complete);
    }
    if let PreparationInput::Authored(main) = input {
        let mut screen = native_window::Screen::new("Preparing shading-rate outputs", cancel);
        screen.show(&mut guest.renderer, "Reading shading-rate renderer", 0, 1)?;
        let result = super::authored::prepare_shading_rate_outputs(
            &mut guest,
            &root,
            main,
            &mut screen,
            true,
        );
        let finished = screen.finish(&mut guest.renderer);
        let complete = result?;
        finished?;
        return Ok(complete);
    }
    let mut screen = native_window::Screen::new("Preparing known pipelines", cancel);
    let renderer = &mut guest.renderer;
    let scope = if selected.is_some() {
        "selected"
    } else {
        "retained"
    };
    eprintln!(
        "nvn: offline pipeline preparation PREPARING native=true compiler={} scope={scope} policy={policy}",
        shader::native::compiler_identity()
    );
    let shaders = std::sync::Arc::get_mut(&mut guest.shaders)
        .expect("shaders shared before offline prep");
    let compute = shaders.prepare_startup(
        &mut guest.device,
        &root,
        selected.as_ref().map(|s| s.0.as_slice()),
        |_, phase, done, total| screen.show(renderer, phase, done, total),
    )?;
    let graphics = guest.commands.prepare_graphics_startup(
        shaders,
        &mut guest.device,
        &root,
        selected.as_ref().map(|s| s.1.as_slice()),
        |_, done, total| screen.show(renderer, "Known graphics pipelines", done, total),
    )?;
    screen.finish(renderer)?;
    // Drop the owners before reporting completion. Their teardown drains
    // accepted source work and reaps owned compiler children.
    drop(guest);
    eprintln!(
        "nvn: offline pipeline preparation finished native=true compiler={} scope={scope} policy={policy} compute_complete={compute} graphics_complete={graphics}",
        shader::native::compiler_identity()
    );
    Ok(compute && graphics)
}

enum Selection {
    Retained {
        compute: Vec<PathBuf>,
        graphics: Vec<PathBuf>,
    },
    Originals(Vec<[u8; 32]>),
}

fn read_selection(path: &Path, root: &Path) -> Result<Selection, BootFault> {
    const LIMIT: usize = 4096;
    const BYTES: usize = 80 * LIMIT;
    let mut text = String::new();
    File::open(path)
        .map_err(fault)?
        .take(BYTES as u64 + 1)
        .read_to_string(&mut text)
        .map_err(fault)?;
    if text.is_empty() || text.len() > BYTES {
        return Err(fault("retained pipeline selection size"));
    }
    let mut seen = HashSet::new();
    let (mut compute, mut graphics, mut originals) = (Vec::new(), Vec::new(), Vec::new());
    let hex = |value: &str, len| {
        value.len() == len
            && value
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    };
    for row in text.lines() {
        if seen.len() == LIMIT || !seen.insert(row) {
            return Err(fault("duplicate or excess retained pipeline selection"));
        }
        let (kind, key) = row
            .split_once('\t')
            .ok_or_else(|| fault("retained pipeline selection row"))?;
        match kind {
            "original" if hex(key, 64) => {
                let mut source = [0; 32];
                for (index, out) in source.iter_mut().enumerate() {
                    *out = u8::from_str_radix(&key[index * 2..index * 2 + 2], 16).map_err(fault)?;
                }
                originals.push(source);
            }
            "graphics" if hex(key, 64) => {
                graphics.push(
                    root.join("nvn-device-graphics")
                        .join(format!("native-{key}.pipeline")),
                );
            }
            "compute" if key.strip_suffix(".compute").is_some_and(|key| hex(key, 16)) => {
                compute.push(root.join("native-direct").join(key));
            }
            _ => return Err(fault("invalid retained pipeline selection key")),
        }
    }
    if originals.is_empty() {
        Ok(Selection::Retained { compute, graphics })
    } else if compute.is_empty() && graphics.is_empty() {
        Ok(Selection::Originals(originals))
    } else {
        Err(fault(
            "original shader selection cannot mix with retained pipelines",
        ))
    }
}
