// SPDX-License-Identifier: AGPL-3.0-or-later
//! `telemetry.locale`, in `en_US` form.
//!
//! `LC_ALL`, `LC_MESSAGES` and `LANG` are unset on Windows and for macOS GUI
//! launches, so reading only those yields nothing for most desktop users. They
//! are read first, then the operating system is asked: the user's `LocaleName`
//! (what `GetUserDefaultLocaleName` reports) on Windows, the `AppleLocale`
//! default on macOS.

/// This process's locale, or `None` when nothing usable is set.
pub fn detect() -> Option<String> {
    for var in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Some(found) = std::env::var(var).ok().as_deref().and_then(normalize) {
            return Some(found);
        }
    }
    os_locale()
}

/// `en-US`, `en_US.UTF-8`, `de_DE@euro` and `zh-Hans-CN` become `en_US`,
/// `en_US`, `de_DE` and `zh_Hans_CN`. `C`, `POSIX` and anything that is not
/// letters and separators is `None`. At most 20 characters, the column width.
pub fn normalize(raw: &str) -> Option<String> {
    let base = raw.trim().split(['.', '@']).next()?;
    if base.is_empty() || base.eq_ignore_ascii_case("c") || base.eq_ignore_ascii_case("posix") {
        return None;
    }
    let parts: Vec<&str> = base.split(['-', '_']).collect();
    if parts
        .iter()
        .any(|p| p.is_empty() || !p.bytes().all(|b| b.is_ascii_alphanumeric()))
    {
        return None;
    }
    let mut out = String::new();
    for (i, part) in parts.iter().enumerate() {
        if i > 0 {
            out.push('_');
        }
        if i == 0 {
            out.push_str(&part.to_ascii_lowercase());
        } else if part.len() == 4 && part.bytes().all(|b| b.is_ascii_alphabetic()) {
            // A script subtag: Hans, Latn.
            out.push_str(&part[..1].to_ascii_uppercase());
            out.push_str(&part[1..].to_ascii_lowercase());
        } else {
            out.push_str(&part.to_ascii_uppercase());
        }
    }
    (out.len() <= 20 && parts[0].bytes().all(|b| b.is_ascii_alphabetic())).then_some(out)
}

#[cfg(windows)]
fn os_locale() -> Option<String> {
    // `GetUserDefaultLocaleName` answers from the user's `LocaleName` value.
    // It is read through `reg.exe` rather than FFI, so the core library keeps
    // its zero-`unsafe` property (SECURITY_AUDIT.md). `reg.exe` is run by
    // absolute path, with no window, on the telemetry thread only.
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
    let reg = std::path::Path::new(&root).join("System32").join("reg.exe");
    let out = std::process::Command::new(reg)
        .args([
            "query",
            "HKCU\\Control Panel\\International",
            "/v",
            "LocaleName",
        ])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    parse_reg_query(&String::from_utf8_lossy(&out.stdout))
}

/// The value of `LocaleName` in `reg query` output:
/// `    LocaleName    REG_SZ    en-US`.
#[cfg(any(windows, test))]
fn parse_reg_query(text: &str) -> Option<String> {
    text.lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>())
        .find(|words| words.len() == 3 && words[0] == "LocaleName" && words[1] == "REG_SZ")
        .and_then(|words| normalize(words[2]))
}

#[cfg(target_os = "macos")]
fn os_locale() -> Option<String> {
    // A GUI launch has no LANG. `defaults` is part of the base system; it is
    // run by absolute path so nothing on PATH can stand in for it.
    let out = std::process::Command::new("/usr/bin/defaults")
        .args(["read", "-g", "AppleLocale"])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    normalize(std::str::from_utf8(&out.stdout).ok()?)
}

#[cfg(not(any(windows, target_os = "macos")))]
fn os_locale() -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locales_normalize_to_the_underscore_form() {
        assert_eq!(normalize("en-US").as_deref(), Some("en_US"));
        assert_eq!(normalize("en_US.UTF-8").as_deref(), Some("en_US"));
        assert_eq!(normalize("de_DE@euro").as_deref(), Some("de_DE"));
        assert_eq!(normalize("zh-Hans-CN").as_deref(), Some("zh_Hans_CN"));
        assert_eq!(normalize("fr").as_deref(), Some("fr"));
        assert_eq!(normalize("es-419").as_deref(), Some("es_419"));
        assert_eq!(normalize("C"), None);
        assert_eq!(normalize("C.UTF-8"), None);
        assert_eq!(normalize("POSIX"), None);
        assert_eq!(normalize(""), None);
        assert_eq!(normalize("en US"), None);
        assert_eq!(normalize("/etc/locale"), None);
        assert_eq!(normalize("abcdefghij-klmnopqrstuv"), None);
    }

    #[test]
    fn the_registry_answer_is_parsed_and_normalized() {
        let text = "\r\nHKEY_CURRENT_USER\\Control Panel\\International\r\n    LocaleName    REG_SZ    en-GB\r\n\r\n";
        assert_eq!(parse_reg_query(text).as_deref(), Some("en_GB"));
        assert_eq!(parse_reg_query("ERROR: nothing"), None);
    }

    #[cfg(windows)]
    #[test]
    fn windows_answers_a_locale_without_any_environment() {
        // Every Windows account has a user default locale.
        assert!(os_locale().is_some());
    }
}
