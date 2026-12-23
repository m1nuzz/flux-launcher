//! Path and result-identity helpers shared by settings migration and
//! application identity code.

/// Maximum length of a plain (non-verbatim) Windows path we are willing to
/// produce by stripping the `\\?\` prefix. Longer paths keep the verbatim
/// prefix because removing it can push them past what legacy APIs accept.
const MAX_PLAIN_PATH_CHARS: usize = 259;

fn starts_with_ascii_case_insensitive(value: &str, prefix: &str) -> bool {
    value
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

/// Removes a Windows verbatim prefix when it is safe to do so.
///
/// `\\?\C:\...` becomes `C:\...`, `\\?\UNC\server\share` becomes
/// `\\server\share`; the trailing separator of a drive root is preserved.
/// Volume GUID paths, device paths and paths that would exceed the legacy
/// length limit or end in a dot/space are left untouched. Non-Windows callers
/// simply get the input back.
pub fn strip_verbatim_prefix(path: &str) -> String {
    if !starts_with_ascii_case_insensitive(path, r"\\?\") {
        return path.to_owned();
    }
    let rest = &path[4..];
    let candidate = if starts_with_ascii_case_insensitive(rest, r"UNC\") {
        let server_and_share = &rest[4..];
        if server_and_share.is_empty() {
            return path.to_owned();
        }
        format!(r"\\{server_and_share}")
    } else {
        let bytes = rest.as_bytes();
        let has_drive_prefix = bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && (bytes[2] == b'\\' || bytes[2] == b'/');
        if !has_drive_prefix {
            return path.to_owned();
        }
        rest.to_owned()
    };
    if candidate.is_empty()
        || candidate.ends_with('.')
        || candidate.ends_with(' ')
        || candidate.chars().count() > MAX_PLAIN_PATH_CHARS
    {
        return path.to_owned();
    }
    candidate
}

fn normalize_application_component(component: &str) -> String {
    if let Some(identity) = component.strip_prefix("application:target:") {
        return format!("application:target:{}", strip_verbatim_prefix(identity));
    }
    if let Some(source) = component.strip_prefix("application:source:") {
        return format!("application:source:{}", strip_verbatim_prefix(source));
    }
    component.to_owned()
}

/// Normalizes the verbatim prefix inside a stored result id without changing
/// its case. `file:` ids keep the exact path spelling Everything reports, while
/// `application:` ids only get their path components cleaned.
pub fn normalize_result_id(id: &str) -> String {
    let id = id.trim();
    if let Some(path) = id.strip_prefix("file:") {
        return format!("file:{}", strip_verbatim_prefix(path));
    }
    let Some((head, suffix)) = id.split_once('|') else {
        return normalize_application_component(id);
    };
    let normalized_head = normalize_application_component(head);
    if let Some(shortcut) = suffix.strip_prefix("shortcut:") {
        return format!(
            "{normalized_head}|shortcut:{}",
            strip_verbatim_prefix(shortcut)
        );
    }
    format!("{normalized_head}|{suffix}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_drive_and_unc_verbatim_prefixes() {
        assert_eq!(
            strip_verbatim_prefix(r"\\?\C:\Program Files\Flux\flux.exe"),
            r"C:\Program Files\Flux\flux.exe"
        );
        assert_eq!(strip_verbatim_prefix(r"\\?\c:\"), r"c:\");
        assert_eq!(
            strip_verbatim_prefix(r"\\?\UNC\server\share\tool.cmd"),
            r"\\server\share\tool.cmd"
        );
        assert_eq!(
            strip_verbatim_prefix(r"\\?\unc\server\share"),
            r"\\server\share"
        );
    }

    #[test]
    fn keeps_non_drive_verbatim_paths_and_unsafe_tails() {
        assert_eq!(
            strip_verbatim_prefix(r"\\?\Volume{01234567-89ab-cdef-0123-456789abcdef}\x"),
            r"\\?\Volume{01234567-89ab-cdef-0123-456789abcdef}\x"
        );
        assert_eq!(
            strip_verbatim_prefix(r"\\?\GLOBALROOT\Device\HarddiskVolume1\x"),
            r"\\?\GLOBALROOT\Device\HarddiskVolume1\x"
        );
        assert_eq!(strip_verbatim_prefix(r"\\?\pipe\name"), r"\\?\pipe\name");
        assert_eq!(
            strip_verbatim_prefix(r"\\?\C:\trailing."),
            r"\\?\C:\trailing."
        );
        assert_eq!(
            strip_verbatim_prefix(r"\\?\C:\trailing "),
            r"\\?\C:\trailing "
        );
        assert_eq!(
            strip_verbatim_prefix(r"C:\already\plain"),
            r"C:\already\plain"
        );
    }

    #[test]
    fn leaves_very_long_paths_verbatim() {
        let long = format!(r"\\?\C:\{}", "a".repeat(300));
        assert_eq!(strip_verbatim_prefix(&long), long);
    }

    #[test]
    fn normalizes_ids_without_lowercasing_file_paths() {
        assert_eq!(
            normalize_result_id(r"file:C:\Users\Alice\Run.CMD"),
            r"file:C:\Users\Alice\Run.CMD"
        );
        assert_eq!(
            normalize_result_id(r"file:\\?\C:\Users\Alice\Run.CMD"),
            r"file:C:\Users\Alice\Run.CMD"
        );
        assert_eq!(
            normalize_result_id(r"application:target:\\?\c:\program files\app\app.exe"),
            r"application:target:c:\program files\app\app.exe"
        );
        assert_eq!(
            normalize_result_id(
                r"application:target:\\?\c:\program files\chrome\chrome_proxy.exe|shortcut:\\?\c:\users\a\app.lnk"
            ),
            r"application:target:c:\program files\chrome\chrome_proxy.exe|shortcut:c:\users\a\app.lnk"
        );
        assert_eq!(
            normalize_result_id(r"application:target:c:\tools\pwsh.exe|args:-nologo \\?\C:\keep"),
            r"application:target:c:\tools\pwsh.exe|args:-nologo \\?\C:\keep"
        );
        assert_eq!(normalize_result_id(r"system:settings"), r"system:settings");
    }
}
