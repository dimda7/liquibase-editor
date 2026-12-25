//! Formats paths for display and the clipboard.

use std::{borrow::Cow, path::Path};

pub(crate) fn display_path(path: &Path) -> Cow<'_, str> {
    let text = path.to_string_lossy();
    #[cfg(windows)]
    if let Cow::Borrowed(text) = text {
        return friendly_windows_path(text);
    }
    text
}

#[cfg(any(windows, test))]
fn friendly_windows_path(path: &str) -> Cow<'_, str> {
    if let Some(unc) = path.strip_prefix(r"\\?\UNC\")
        && let Some((server, share)) = unc.split_once('\\')
        && !server.is_empty()
        && !share.is_empty()
        && fits_normal_windows_path(unc, 2)
    {
        return Cow::Owned(format!(r"\\{unc}"));
    }
    if let Some(local) = path.strip_prefix(r"\\?\")
        && let [drive, b':', b'\\', ..] = local.as_bytes()
        && drive.is_ascii_alphabetic()
        && fits_normal_windows_path(&local[3..], 3)
    {
        return Cow::Borrowed(local);
    }
    Cow::Borrowed(path)
}

#[cfg(any(windows, test))]
fn fits_normal_windows_path(path: &str, prefix_len: usize) -> bool {
    // Keep the prefix when Win32 normalization could change the path.
    path.encode_utf16().take(260).count() + prefix_len < 260
        && path
            .strip_suffix('\\')
            .unwrap_or(path)
            .split_terminator('\\')
            .all(is_normal_windows_component)
}

#[cfg(any(windows, test))]
fn is_normal_windows_component(name: &str) -> bool {
    if name.is_empty()
        || name.starts_with(' ')
        || name.ends_with([' ', '.'])
        || name.contains(['/', ':', '*', '?', '"', '<', '>', '|'])
        || name.chars().any(|ch| ch <= '\u{1f}')
    {
        return false;
    }
    let stem = name.split('.').next().unwrap_or(name).trim_end_matches(' ');
    let stem = stem.to_ascii_uppercase();
    if matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) {
        return false;
    }
    !matches!(
        stem.strip_prefix("COM")
            .or_else(|| stem.strip_prefix("LPT")),
        Some("1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shows_drive_paths_and_network_shares_in_standard_form() {
        for (input, expected) in [
            (r"\\?\G:\ii\tmp", r"G:\ii\tmp"),
            (r"\\?\G:\", r"G:\"),
            (r"\\?\UNC\server\share\файл", r"\\server\share\файл"),
            (r"G:\ii\tmp", r"G:\ii\tmp"),
        ] {
            assert_eq!(friendly_windows_path(input), expected);
        }
    }

    #[test]
    fn preserves_paths_that_need_the_prefix() {
        for path in [
            r"\\?\Volume{123}\tmp",
            r"\\?\G:\tmp\folder.",
            r"\\?\G:\tmp\NUL.txt",
            r"\\?\G:\tmp\COM¹.txt",
            r"\\?\G:\tmp\..\file",
        ] {
            assert_eq!(friendly_windows_path(path), path);
        }
        let long_path = format!(r"\\?\G:\{}\file", "a".repeat(252));
        assert_eq!(friendly_windows_path(&long_path), long_path);
    }
}
