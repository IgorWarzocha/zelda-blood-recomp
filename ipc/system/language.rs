//! Switch language codes from `ov_language` and `switch_language`.

use crate::Error;

pub const CODES: &[&str] = &[
    "ja", "en-US", "fr", "de", "it", "es", "ko", "nl", "pt", "ru", "en-GB", "fr-CA", "es-419",
    "zh-Hans", "zh-Hant", "pt-BR",
];

/// `LanguageCode` in `x0`: the code's bytes, little-endian, in a `u64`.
pub fn pack_code(code: &str) -> u64 {
    let mut packed = 0u64;
    for (index, byte) in code.as_bytes().iter().enumerate() {
        packed |= u64::from(*byte) << (8 * index);
    }
    packed
}

/// `TOTK_LANG` when set, otherwise the BCP 47 tag (`TOTK_LOCALE` or the user locale).
pub fn desired_code(
    configured: Option<&str>,
    locale: Option<&str>,
    user_locale: &str,
) -> Result<&'static str, Error> {
    if let Some(code) = configured.filter(|code| !code.is_empty()) {
        return match code {
            "zh-CN" => Ok("zh-Hans"),
            "zh-TW" => Ok("zh-Hant"),
            other => CODES
                .iter()
                .copied()
                .find(|known| *known == other)
                .ok_or(Error::Fatal("TOTK_LANG is not a Switch language code")),
        };
    }
    let tag = locale.filter(|tag| !tag.is_empty()).unwrap_or(user_locale);
    Ok(switch_language(tag))
}

pub fn desired_language(
    configured: Option<&str>,
    locale: Option<&str>,
    user_locale: &str,
) -> Result<u64, Error> {
    desired_code(configured, locale, user_locale).map(pack_code)
}

/// The Switch language for a BCP 47 tag. A language the game does not ship is `en-US`.
pub fn switch_language(tag: &str) -> &'static str {
    let (lang, region, script) = split_tag(tag);
    if matches!(lang.as_str(), "ja" | "de" | "it" | "nl" | "ru" | "ko" | "pt") {
        return match lang.as_str() {
            "ja" => "ja",
            "de" => "de",
            "it" => "it",
            "nl" => "nl",
            "ru" => "ru",
            "ko" => "ko",
            _ => "pt",
        };
    }
    if lang == "fr" {
        return if region == "CA" { "fr-CA" } else { "fr" };
    }
    if lang == "es" {
        return if !region.is_empty() && region != "ES" {
            "es-419"
        } else {
            "es"
        };
    }
    if lang == "zh" {
        return if script == "Hant" || matches!(region.as_str(), "TW" | "HK" | "MO") {
            "zh-Hant"
        } else {
            "zh-Hans"
        };
    }
    if lang == "en" {
        return if matches!(region.as_str(), "GB" | "IE" | "AU" | "NZ") {
            "en-GB"
        } else {
            "en-US"
        };
    }
    "en-US"
}

fn split_tag(tag: &str) -> (String, String, String) {
    let mut parts = tag.split(|ch| ch == '-' || ch == '_');
    let raw = parts.next().unwrap_or("");
    let lang = if raw.len() >= 8 {
        String::new()
    } else {
        raw.chars()
            .map(|ch| ch.to_ascii_lowercase())
            .collect::<String>()
    };
    let mut region = String::new();
    let mut script = String::new();
    for part in parts {
        let chars: Vec<char> = part.chars().collect();
        if chars.len() == 2 && chars.iter().all(|ch| ch.is_ascii_alphabetic()) {
            region = chars
                .into_iter()
                .map(|ch| ch.to_ascii_uppercase())
                .collect();
        } else if chars.len() == 3 && chars.iter().all(|ch| ch.is_ascii_digit()) {
            region = part.to_string();
        } else if chars.len() == 4 && script.is_empty() {
            script = chars
                .into_iter()
                .enumerate()
                .map(|(index, ch)| {
                    if index == 0 {
                        ch.to_ascii_uppercase()
                    } else {
                        ch.to_ascii_lowercase()
                    }
                })
                .collect();
        }
    }
    (lang, region, script)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_map_like_the_c_override() {
        assert_eq!(switch_language("en-GB"), "en-GB");
        assert_eq!(switch_language("en"), "en-US");
        assert_eq!(switch_language("fr-CA"), "fr-CA");
        assert_eq!(switch_language("fr-FR"), "fr");
        assert_eq!(switch_language("es-MX"), "es-419");
        assert_eq!(switch_language("es-ES"), "es");
        assert_eq!(switch_language("es"), "es");
        assert_eq!(switch_language("zh-TW"), "zh-Hant");
        assert_eq!(switch_language("zh-Hant"), "zh-Hant");
        assert_eq!(switch_language("zh-CN"), "zh-Hans");
        assert_eq!(switch_language("pt-BR"), "pt");
        assert_eq!(switch_language("xx-YY"), "en-US");
    }

    #[test]
    fn configured_codes_and_packing() {
        assert_eq!(desired_code(Some("zh-CN"), None, "en-US").unwrap(), "zh-Hans");
        assert_eq!(desired_code(Some("zh-TW"), None, "en-US").unwrap(), "zh-Hant");
        assert_eq!(desired_code(Some("ja"), None, "en-US").unwrap(), "ja");
        assert!(desired_code(Some("nope"), None, "en-US").is_err());
        assert_eq!(desired_code(None, Some("en-GB"), "ja").unwrap(), "en-GB");
        assert_eq!(desired_code(None, None, "de-DE").unwrap(), "de");
        assert_eq!(pack_code("ja"), u64::from(b'j') | (u64::from(b'a') << 8));
        assert_eq!(desired_language(Some("en-US"), None, "ja").unwrap(), pack_code("en-US"));
    }
}
