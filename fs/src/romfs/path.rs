//! RomFS path checks from `runtime/romfs_path.h`.

/// A RomFS mount name: one relative component, shorter than 32 bytes, no `:` or `/`.
pub fn mount_name_ok(name: &str) -> bool {
    name.len() < 32 && !name.contains(':') && !name.contains('/') && relative_ok(name)
}

/// RomFS-relative path: non-empty, no leading `/`, no `\`, no empty, `.`, or `..` component.
///
/// A trailing slash is a directory form. An empty component before that slash is rejected.
pub fn relative_ok(path: &str) -> bool {
    let bytes = path.as_bytes();
    if bytes.is_empty() || bytes[0] == b'/' || path.contains('\\') {
        return false;
    }
    let mut rest = path;
    loop {
        if rest.is_empty() {
            return true;
        }
        let (part, next) = match rest.split_once('/') {
            Some((part, next)) => (part, Some(next)),
            None => (rest, None),
        };
        if part.is_empty() || part == "." || part == ".." {
            return false;
        }
        match next {
            None => return true,
            Some(next) => rest = next,
        }
    }
}

/// `"<mount>:/<path>"` to the relative path.
///
/// Repeated slashes after the mount root are skipped. Traversal, backslashes,
/// and empty interior components are rejected.
pub fn relative_path<'a>(mount: &str, path: &'a str) -> Option<&'a str> {
    if mount.is_empty() || !path.starts_with(mount) {
        return None;
    }
    let rest = &path[mount.len()..];
    let bytes = rest.as_bytes();
    if bytes.len() < 2 || bytes[0] != b':' || bytes[1] != b'/' {
        return None;
    }
    let mut relative = &rest[2..];
    while let Some(stripped) = relative.strip_prefix('/') {
        relative = stripped;
    }
    relative_ok(relative).then_some(relative)
}

pub(crate) fn alias_len(aliases: &[String], path: &str) -> Option<usize> {
    let colon = path.find(':')?;
    if colon == 0 || colon >= 32 {
        return None;
    }
    let name = &path[..colon];
    aliases.iter().any(|have| have == name).then_some(colon)
}

pub(crate) fn file_relative<'a>(aliases: &[String], path: &'a str) -> Option<&'a str> {
    let len = alias_len(aliases, path)?;
    relative_path(&path[..len], path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_paths_follow_the_runtime_cases() {
        let cases = [
            ("rom:/a/b.bin", Some("a/b.bin")),
            ("rom://a/b.bin", Some("a/b.bin")),
            ("rom:///a/b.bin", Some("a/b.bin")),
            ("rom:/a", Some("a")),
            ("rom:/a/", Some("a/")),
            ("rom:/a/b/", Some("a/b/")),
            ("rom:/../main", None),
            ("rom://../a", None),
            ("rom:/a/../b", None),
            ("rom:/a/./b", None),
            ("rom:/a//b", None),
            ("rom:/a\\b", None),
            ("rom:/", None),
            ("rom://", None),
            ("rom:a", None),
            ("ro:/a", None),
            ("romx:/a", None),
            ("rom:/.", None),
            ("rom:/..", None),
            ("ROM:/a", None),
        ];
        for (path, want) in cases {
            assert_eq!(relative_path("rom", path), want, "{path}");
        }
        assert_eq!(relative_path("", ":/a"), None);
        assert_eq!(relative_path("rom", ""), None);
    }
}
