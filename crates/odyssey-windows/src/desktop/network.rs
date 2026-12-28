//! Normalize explicit server addresses for Windows filesystem providers.
//! No credentials in URIs. Authentication belongs to the provider.
use super::*;
use windows::Win32::NetworkManagement::WNet::RESOURCETYPE_DISK;
optional_windows_api!(NetworkDialogs, "mpr.dll", {
    connect: unsafe extern "system" fn(HWND, u32) -> WIN32_ERROR => "WNetConnectionDialog",
    disconnect: unsafe extern "system" fn(HWND, u32) -> WIN32_ERROR => "WNetDisconnectDialog",
});
#[test]
fn system_network_dialog_entrypoints_are_available() {
    assert!(NetworkDialogs::get().is_some());
}
pub(super) fn address(text: &str) -> Result<PathBuf> {
    let bad = || {
        Error::new(
            E_INVALIDARG,
            "Use a UNC share, smb://host/share, sftp://user@host/path, or davs://host/path without a password.",
        )
    };
    let text = text.trim();
    if let Some(rest) = text.strip_prefix(r"\\") {
        if rest.starts_with(['.', '?'])
            || rest.contains(':')
            || rest.split('\\').take(2).filter(|s| !s.is_empty()).count() != 2
        {
            return Err(bad());
        }
        return Ok(PathBuf::from(text));
    }
    let (scheme, rest) = text.split_once("://").ok_or_else(bad)?;
    let (server, tail) = rest.split_once('/').unwrap_or((rest, ""));
    let valid = |s: &str| {
        !s.is_empty()
            && !s.starts_with(['.', '-'])
            && !s.ends_with('.')
            && s.bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-._".contains(&c))
    };
    let tail = tail.trim_end_matches('/');
    if tail.contains(['\\', '?', '#', '%', '*', ':', '"', '<', '>', '|'])
        || tail.chars().any(char::is_control)
        || (!tail.is_empty()
            && tail
                .split('/')
                .any(|s| matches!(s, "" | "." | "..") || s.ends_with(['.', ' '])))
    {
        return Err(bad());
    }
    let mut path = match scheme {
        "smb" if valid(server) && !tail.is_empty() => format!(r"\\{server}"),
        "davs" | "https" if valid(server) => format!(r"\\{server}@SSL\DavWWWRoot"),
        "sftp" => {
            let (user, host) = server.split_once('@').ok_or_else(bad)?;
            let (host, port) = if let Some((host, port)) = host.split_once(':') {
                let number = port
                    .parse::<u16>()
                    .ok()
                    .filter(|n| *n != 0)
                    .ok_or_else(bad)?;
                (host, format!("!{number}"))
            } else {
                (host, String::new())
            };
            if !valid(host) || !valid(user) {
                return Err(bad());
            }
            format!(r"\\sshfs.r\{user}@{host}{port}")
        }
        _ => return Err(bad()),
    };
    if !tail.is_empty() {
        path.push('\\');
        path.push_str(&tail.replace('/', r"\"))
    }
    Ok(path.into())
}
pub(super) fn map_dialog(hwnd: HWND, disconnect: bool) -> Result<()> {
    let api = NetworkDialogs::get()
        .ok_or_else(|| Error::new(E_FAIL, "Windows network dialogs are unavailable."))?;
    let result = unsafe {
        if disconnect {
            (api.disconnect)(hwnd, RESOURCETYPE_DISK.0)
        } else {
            (api.connect)(hwnd, RESOURCETYPE_DISK.0)
        }
    };
    if result.0 == u32::MAX || result == ERROR_CANCELLED {
        return Ok(());
    }
    result.ok()
}
#[test]
fn parses_network_paths_without_contacting_servers() {
    for (input, expected) in [
        ("smb://nas/Share/Project Ω", r"\\nas\Share\Project Ω"),
        (
            "sftp://person@host:2200/doc",
            r"\\sshfs.r\person@host!2200\doc",
        ),
        (
            "davs://files.example.com/docs",
            r"\\files.example.com@SSL\DavWWWRoot\docs",
        ),
        (r"\\server\share", r"\\server\share"),
    ] {
        assert_eq!(address(input).unwrap(), Path::new(expected));
    }
    for bad in [
        "sftp://user:secret@server/foo",
        "smb://host/../data",
        "http://host/dir",
        "smb://host",
        r"\\.\C:",
        "davs://a/b%2fc",
    ] {
        assert!(address(bad).is_err())
    }
}
