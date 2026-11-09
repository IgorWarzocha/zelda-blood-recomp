//! Locale tags, the CJK font, and the operating-system string.

use std::sync::Mutex;

use crate::{Result, os};

static UI: Mutex<Option<&'static str>> = Mutex::new(None);
static LOCALE: Mutex<Option<&'static str>> = Mutex::new(None);

/// BCP-47 tag such as `ru-RU`. Empty when the system gives none.
pub fn ui_language() -> Result<&'static str> {
    tag(&UI, &["LC_ALL", "LC_MESSAGES", "LANG"])
}

/// Regional format as a BCP-47 tag. Empty when the system gives none.
pub fn user_locale() -> Result<&'static str> {
    tag(&LOCALE, &["LC_ALL", "LC_TIME", "LANG"])
}

fn tag(slot: &'static Mutex<Option<&'static str>>, names: &[&str]) -> Result<&'static str> {
    let mut guard = slot.lock().unwrap_or_else(|err| err.into_inner());
    if let Some(text) = *guard {
        return Ok(text);
    }
    let owned = locale_tag(names);
    if owned.is_empty() {
        return Ok("");
    }
    let leaked: &'static str = Box::leak(owned.into_boxed_str());
    *guard = Some(leaked);
    Ok(leaked)
}

fn locale_tag(names: &[&str]) -> String {
    let Some(value) = names
        .iter()
        .find_map(|name| std::env::var(name).ok())
        .filter(|value| !value.is_empty())
    else {
        return String::new();
    };
    if value == "C" || value.starts_with("C.") || value == "POSIX" {
        return String::new();
    }
    value
        .chars()
        .take_while(|ch| *ch != '.' && *ch != '@')
        .map(|ch| if ch == '_' { '-' } else { ch })
        .take(31)
        .collect()
}

/// System font for a catalog language (`ja`, `ko`, `zh-Hans`, `zh-Hant`).
pub fn font_path(lang: &str, out: &mut [u8]) -> Result<()> {
    if !matches!(lang, "ja" | "ko" | "zh-Hans" | "zh-Hant") {
        return Err(crate::Error::Unavailable);
    }
    const FILES: &[&str] = &[
        "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/google-noto-cjk/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
    ];
    for path in FILES {
        if crate::fs::file_exists(path)? {
            return os::write_c_buf(out, path.as_bytes());
        }
    }
    Err(crate::Error::Unavailable)
}

/// Operating system and build, for example a Linux release string.
pub fn os_version(out: &mut [u8]) -> Result<()> {
    let mut name = "Linux".to_string();
    if let Ok(text) = std::fs::read_to_string("/etc/os-release") {
        for line in text.lines() {
            let Some(value) = line.strip_prefix("PRETTY_NAME=") else {
                continue;
            };
            let value = value.trim_matches('"').trim_end_matches('\n');
            if !value.is_empty() {
                name = value.to_string();
            }
            break;
        }
    }
    let mut info = unsafe { std::mem::zeroed() };
    let text = if unsafe { libc::uname(&mut info) } == 0 {
        let release = os::cstr_lossy(unsafe { std::ffi::CStr::from_ptr(info.release.as_ptr()) });
        format!("{name} (Linux {release})")
    } else {
        name
    };
    os::write_c_buf(out, text.as_bytes())
}

/// Writes the path stderr is writing to. `Ok(false)` when stderr is not a file.
pub fn stderr_path(out: &mut [u8]) -> Result<bool> {
    let mut info = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(2, &mut info) } != 0 || !os::is_reg(info.st_mode) || out.len() < 2 {
        return Ok(false);
    }
    let n = unsafe {
        libc::readlink(
            c"/proc/self/fd/2".as_ptr(),
            out.as_mut_ptr() as *mut libc::c_char,
            out.len() - 1,
        )
    };
    if n <= 0 || n as usize >= out.len() - 1 {
        return Ok(false);
    }
    out[n as usize] = 0;
    Ok(true)
}
