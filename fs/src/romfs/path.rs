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
/// and empty interior components are rejected. Guest requests normalize repeated
/// separators separately; this canonical-name validation stays strict.
pub fn relative_path<'a>(mount: &str, path: &'a str) -> Option<&'a str> {
    let relative = after_mount(mount, path)?;
    relative_ok(relative).then_some(relative)
}

fn after_mount<'a>(mount: &str, path: &'a str) -> Option<&'a str> {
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
    Some(relative)
}

/// Normalize only mounted guest requests, bounded by the 4096-byte C path buffer.
/// Dot components and backslashes remain for the strict validator to reject.
pub(crate) fn collapsed_request(aliases: &[String], path: &str) -> Option<String> {
    let len = alias_len(aliases, path)?;
    let body = after_mount(&path[..len], path)?;
    let mut collapsed = String::new();
    for ch in body.chars() {
        if ch == '/' && collapsed.ends_with('/') {
            continue;
        }
        if collapsed.len() + ch.len_utf8() > 4095 {
            return None;
        }
        collapsed.push(ch);
    }
    Some(collapsed)
}

pub(crate) fn alias_len(aliases: &[String], path: &str) -> Option<usize> {
    let colon = path.find(':')?;
    if colon == 0 || colon >= 32 {
        return None;
    }
    let name = &path[..colon];
    aliases.iter().any(|have| have == name).then_some(colon)
}

/// Voice requests include `content://Voice/Resource//Stream/...`; indexed names
/// have single separators. Normalize before applying the same traversal checks.
pub(crate) fn file_relative(aliases: &[String], path: &str) -> Option<String> {
    let relative = collapsed_request(aliases, path)?;
    relative_ok(&relative).then_some(relative)
}
