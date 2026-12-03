use std::path::Path;

/// Discover actual shader archives before guest execution. Native lowering is
/// reusable without guessing the texture/attribute/render-state specialization
/// that the guest will later supply. Captured recipes prepare those separately.
pub fn prepare_shader_sources_with_assets(
    romfs: &Path,
    cache: &Path,
    progress: &mut dyn FnMut(usize, usize) -> Result<(), String>,
) -> Result<shader::archive::vertex_profiles::Inventory, String> {
    use shader::archive::vertex_profiles::{Assets, persistence, selected};
    let failure = |detail: String| format!("shader archive preparation: {detail}");
    let root = cache.join("native-source");
    if let Some(inventory) = persistence::try_load_current(&root, romfs) {
        shader::native::initialize_native_products(&root).map_err(failure)?;
        progress(0, 0)?;
        return Ok(inventory);
    }
    let before = persistence::PreparedBacking::capture(romfs).map_err(|err| failure(err.0))?;
    let mut assets = Assets::default();
    let mut rom =
        fs::romfs::RomFs::open_prepared(romfs).map_err(|err| failure(format!("RomFS: {err:?}")))?;
    let mut archives = Vec::new();
    let mut dictionary = None;
    for index in 0..rom.file_count() {
        let Some((path, _, size)) = rom.entry(index) else {
            continue;
        };
        let Ok(path) = std::str::from_utf8(path) else {
            continue;
        };
        if path == "Pack/ZsDic.pack.zs" {
            dictionary = Some((path.to_owned(), size));
        } else if ((path.starts_with("Shader/") || path.starts_with("Layout2Shader/"))
            && (path.ends_with(".zs")
                || path.ends_with(".bfsha")
                || path.ends_with(".bnsh")
                || path.ends_with(".sarc")
                || path.ends_with(".sharcb")))
            || (path.starts_with("Lib/") && path.ends_with(".sarc.zs"))
            || path.ends_with(".blarc.zs")
            || path.ends_with(".blarc")
            || path.ends_with(".vsetb.byml.zs")
            || path.ends_with(".esetb.zs")
            || path == "Movie/Ndve/Ndve-Nvn2-vid_seq5.dat.zs"
            || selected(path)
        {
            archives.push((path.to_owned(), size));
        }
    }
    archives.sort_by(|a, b| a.0.cmp(&b.0));
    let total = archives.len() + usize::from(dictionary.is_some());
    eprintln!(
        "shader: archive discovery selected={} scope=shader-libraries/effects/layouts/movie-decoder; static source discovery is not enumeration of runtime render-state variants",
        archives.len()
    );
    progress(0, total)?;
    rom.mount("shader-preparation")
        .map_err(|err| failure(format!("mount: {err:?}")))?;
    let mut discovery = shader::archive::Discovery::new_native(&cache.join("native-source"));
    let read = |rom: &mut fs::romfs::RomFs, path: &str, size: u64| -> Result<Vec<u8>, String> {
        // Raw archives are streamed one at a time; this guard rejects corrupt
        // indexes, not legitimate preparation work after a time/count budget.
        if size > 1024 * 1024 * 1024 {
            return Err(failure(format!("archive {path} is larger than 1 GiB")));
        }
        let handle = rom
            .open(&format!("shader-preparation:/{path}"), fs::OpenMode::READ)
            .map_err(|err| failure(format!("open {path}: {err:?}")))?;
        let actual = rom
            .size(handle)
            .map_err(|err| failure(format!("size {path}: {err:?}")))?;
        if !(0..=1024 * 1024 * 1024).contains(&actual) {
            let _ = rom.close(handle);
            return Err(failure(format!("archive {path} actual size exceeds 1 GiB")));
        }
        let mut data = vec![
            0;
            usize::try_from(actual).map_err(|_| failure(format!(
                "negative/oversized archive {path}"
            )))?
        ];
        let result = rom.read(handle, 0, &mut data);
        let closed = rom.close(handle);
        let count = result.map_err(|err| failure(format!("read {path}: {err:?}")))?;
        closed.map_err(|err| failure(format!("close {path}: {err:?}")))?;
        if count != data.len() as u64 {
            return Err(failure(format!("short read {path}")));
        }
        Ok(data)
    };
    let mut completed = 0;
    if let Some((path, size)) = dictionary {
        let bytes = read(&mut rom, &path, size)?;
        discovery
            .dictionaries(&bytes)
            .map_err(|err| failure(format!("{path}: {}", err.0)))?;
        assets.dictionaries(&bytes).map_err(|err| failure(err.0))?;
        completed += 1;
        progress(completed, total)?;
    }
    for (path, size) in archives {
        eprintln!("shader: discovering RomFS archive {path}");
        let data = read(&mut rom, &path, size)?;
        assets
            .ingest_with_progress(&path, &data, &mut || {
                progress(completed, total)
                    .map_err(|err| shader::archive::Error(format!("asset progress: {err:?}")))
            })
            .map_err(|err| failure(err.0))?;
        discovery
            .ingest_with_progress(&path, &data, &mut || {
                progress(completed, total)
                    .map_err(|err| shader::archive::Error(format!("loading progress: {err:?}")))
            })
            .map_err(|err| failure(err.0))?;
        completed += 1;
        progress(completed, total)?;
    }
    discovery
        .finish_with_progress(&mut || {
            progress(completed, total)
                .map_err(|err| shader::archive::Error(format!("loading progress: {err:?}")))
        })
        .map_err(|err| failure(err.0))?;
    let inventory = assets.finish();
    let plan =
        persistence::write_plan(&root, &inventory, romfs, &before).map_err(|err| failure(err.0))?;
    shader::native::initialize_native_products(&root).map_err(failure)?;
    eprintln!("shader: checked asset discovery plan {}", plan.display());
    Ok(inventory)
}
