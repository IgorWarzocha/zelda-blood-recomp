//! Exact producer inputs, with local inode proofs for transport hash reuse.
use super::{failure, publication, *};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, Metadata},
    io::Read,
    os::unix::fs::MetadataExt,
    path::{Component, PathBuf},
};

pub(super) fn publish(
    root: &Path,
    digests: &[[u8; 32]],
    recipes: &[Recipe],
    graphics: &[[u8; 32]],
    receipts: &mut dyn Write,
) -> Result<(), Error> {
    let mut paths = BTreeSet::from([PathBuf::from("native-programs.inventory")]);
    for digest in digests {
        paths.insert(PathBuf::from("originals").join(format!("{}.source", hex(digest))));
    }
    let mut sources = BTreeSet::new();
    for recipe in recipes {
        paths.insert(recipe.file()?);
        sources.insert(recipe.identity);
    }
    for key in graphics {
        paths.insert(
            PathBuf::from("native-graphics-requests").join(format!("{}.request", hex(key))),
        );
        let request = n::GraphicsRequest::load(root, *key).map_err(failure)?;
        sources.insert(request.source_identity());
    }
    // Each checksummed request names its complete source. native_files proves
    // that source and its paired stages once for the selected input union.
    for source in sources {
        paths.extend(n::Source::native_files(root, &source).map_err(failure)?);
    }
    let expected = asset_plan(root, &mut paths)?;
    let mut directories = BTreeSet::new();
    let mut batch = Vec::with_capacity(256);
    for relative in &paths {
        check_parents(root, relative, &mut directories)?;
        let (sha, identity) = checked_digest(&root.join(relative))?;
        if expected
            .get(relative)
            .is_some_and(|expected| expected != &sha)
        {
            return Err(failure(
                "asset discovery plan changed during input publication",
            ));
        }
        let path = relative
            .to_str()
            .ok_or_else(|| failure("non-UTF8 preparation input path"))?;
        batch.push(format!(
            "{{\"path\":{},\"sha256\":{},\"identity\":[{},{},{},{},{}]}}",
            publication::string(path),
            publication::string(&hex(&sha)),
            identity[0],
            identity[1],
            identity[2],
            identity[3],
            identity[4]
        ));
        if batch.len() == 256 {
            flush(&mut batch, receipts)?;
        }
    }
    flush(&mut batch, receipts)?;
    eprintln!(
        "nvn: offline exact input files={} originals={} compute_recipes={} graphics_requests={}; no cache walk or provenance/output inputs",
        paths.len(),
        paths.iter().filter(|p| p.starts_with("originals")).count(),
        recipes.len(),
        graphics.len(),
    );
    Ok(())
}

fn asset_plan(
    root: &Path,
    paths: &mut BTreeSet<PathBuf>,
) -> Result<BTreeMap<PathBuf, [u8; 32]>, Error> {
    let pointer = PathBuf::from("asset-discovery-plan.tsv");
    let bytes = match fs::read(root.join(&pointer)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(error) => return Err(failure(error.to_string())),
    };
    // The discovery codec owns validation; transport only follows its exact name.
    let text = std::str::from_utf8(&bytes).map_err(|e| failure(e.to_string()))?;
    let mut names = text.lines().filter_map(|line| line.strip_prefix("plan\t"));
    let name = names
        .next()
        .ok_or_else(|| failure("asset plan pointer has no plan"))?;
    let plan = PathBuf::from(name);
    let sha = plan.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    if names.next().is_some()
        || plan.parent() != Some(Path::new("asset-plans"))
        || plan.extension().is_none_or(|ext| ext != "plan")
        || sha.len() != 64
        || !sha.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err(failure("asset plan pointer path"));
    }
    let mut digest = [0; 32];
    for (index, byte) in digest.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&sha[index * 2..index * 2 + 2], 16)
            .map_err(|e| failure(e.to_string()))?;
    }
    paths.insert(pointer.clone());
    paths.insert(plan.clone());
    Ok(BTreeMap::from([
        (pointer, n::preparation_digest(&bytes)),
        (plan, digest),
    ]))
}

fn check_parents(
    root: &Path,
    relative: &Path,
    checked: &mut BTreeSet<PathBuf>,
) -> Result<(), Error> {
    if relative
        .components()
        .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(failure("non-relative preparation input path"));
    }
    let mut directory = root.to_owned();
    for part in std::iter::once(None).chain(
        relative
            .parent()
            .into_iter()
            .flat_map(|p| p.components())
            .map(Some),
    ) {
        if let Some(part) = part {
            directory.push(part.as_os_str());
        }
        if checked.insert(directory.clone()) {
            let metadata = fs::symlink_metadata(&directory).map_err(|e| failure(e.to_string()))?;
            if !metadata.is_dir() || metadata.file_type().is_symlink() {
                return Err(failure(
                    "preparation input parent is not an owned directory",
                ));
            }
        }
    }
    Ok(())
}

fn identity(metadata: &Metadata) -> [i128; 5] {
    [
        i128::from(metadata.dev()),
        i128::from(metadata.ino()),
        i128::from(metadata.len()),
        i128::from(metadata.mtime()) * 1_000_000_000 + i128::from(metadata.mtime_nsec()),
        i128::from(metadata.ctime()) * 1_000_000_000 + i128::from(metadata.ctime_nsec()),
    ]
}

fn checked_digest(path: &Path) -> Result<([u8; 32], [i128; 5]), Error> {
    let read = || -> std::io::Result<_> {
        let mut file = File::open(path)?;
        let before = file.metadata()?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        let sha = n::preparation_digest(&bytes);
        let after = file.metadata()?;
        let named = fs::symlink_metadata(path)?;
        Ok((before, after, named, bytes.len(), sha))
    };
    let (before, after, named, size, sha) =
        read().map_err(|e| failure(format!("{}: {e}", path.display())))?;
    let proof = identity(&before);
    if !before.is_file()
        || !named.is_file()
        || named.file_type().is_symlink()
        || proof != identity(&after)
        || proof != identity(&named)
        || size as u64 != before.len()
    {
        return Err(failure(format!(
            "unstable preparation input {}",
            path.display()
        )));
    }
    Ok((sha, proof))
}

fn flush(batch: &mut Vec<String>, receipts: &mut dyn Write) -> Result<(), Error> {
    if !batch.is_empty() {
        publication::write(
            receipts,
            &format!(
                "{{\"kind\":\"inventory-files\",\"files\":[{}]}}",
                batch.join(",")
            ),
        )?;
        batch.clear();
    }
    Ok(())
}
