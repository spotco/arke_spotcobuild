// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! Cross-platform mapping between normalized `arke-ssh://` URL paths (`/`-separated) and local
//! OS paths on the peer (Linux `/` roots or Windows drive roots `/C:/...`).
//!
//! When `--root <dir>` is configured (for isolated testing and disposable fixtures), remote URL
//! paths are lexically joined beneath `root` and checked against symlink escape via
//! [`verify_within_root`]. Note: `--root` is a test/fixture confinement aid, not a kernel-level
//! adversarial sandbox.

use std::io;
use std::path::{Component, Path, PathBuf};

use arke_core::{Entry, EntryKind};

/// Whether `name` is a single safe leaf filename (never empty, `.`, `..`, containing path
/// separators, NUL, or a Windows drive-prefix shape like `C:` / `C:foo`).
#[must_use]
pub fn is_plain_leaf_name(name: &str) -> bool {
    if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\', '\0']) {
        return false;
    }
    let bytes = name.as_bytes();
    !(bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
}

/// Whether `path` is a physical filesystem root (`/` on Unix, `C:\` on Windows) that must never
/// be passed to destructive deletion.
#[must_use]
pub fn is_physical_root(path: &Path) -> bool {
    path.parent().is_none()
}

/// How a remote URL path maps onto the peer host's filesystem.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResolvedPath {
    /// Virtual Windows root `/` listing available drive letters (`C:`, `D:`, ...).
    WindowsDriveRoot,
    /// Concrete local filesystem path on the peer.
    Fs(PathBuf),
}

/// Normalizes a remote URL path (`/`-separated, starting with `/`, no `.` or `..` traversal).
pub fn normalize_url_path(raw: &str) -> io::Result<String> {
    if raw.contains('\0') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "path contains NUL byte",
        ));
    }
    let mut parts: Vec<&str> = Vec::new();
    for part in raw.split(['/', '\\']) {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            seg => parts.push(seg),
        }
    }
    if parts.is_empty() {
        return Ok("/".to_owned());
    }
    let mut out = String::with_capacity(raw.len() + 1);
    for seg in parts {
        out.push('/');
        out.push_str(seg);
    }
    Ok(out)
}

/// Resolves a normalized URL path on the current peer OS, optionally jailed to `root_override`.
/// When `root_override` is set, verifies that the canonicalized target (following symlinks) stays
/// within `root_override`.
pub fn resolve_peer_path(url_path: &str, root_override: Option<&Path>) -> io::Result<ResolvedPath> {
    resolve_peer_path_mode(url_path, root_override, true)
}

/// Like [`resolve_peer_path`], but when `root_override` is set, does not follow a final leaf
/// symlink (intended only for `symlink_metadata` / `remove_file` operations on the link itself).
pub fn resolve_peer_path_nofollow(
    url_path: &str,
    root_override: Option<&Path>,
) -> io::Result<ResolvedPath> {
    resolve_peer_path_mode(url_path, root_override, false)
}

fn resolve_peer_path_mode(
    url_path: &str,
    root_override: Option<&Path>,
    follow_leaf: bool,
) -> io::Result<ResolvedPath> {
    let norm = normalize_url_path(url_path)?;
    if let Some(root) = root_override {
        return Ok(ResolvedPath::Fs(join_under_root_mode(
            root,
            &norm,
            follow_leaf,
        )?));
    }
    #[cfg(windows)]
    {
        resolve_windows_url(&norm)
    }
    #[cfg(not(windows))]
    {
        Ok(ResolvedPath::Fs(PathBuf::from(norm)))
    }
}

/// Joins normalized `/a/b` strictly under `root`, rejecting any component that could act as a
/// drive prefix (`C:`, `C:foo`), NTFS alternate data stream (`file:ads`), or traversal segment.
pub fn join_under_root(root: &Path, normalized_url_path: &str) -> io::Result<PathBuf> {
    join_under_root_mode(root, normalized_url_path, true)
}

fn join_under_root_mode(
    root: &Path,
    normalized_url_path: &str,
    follow_leaf: bool,
) -> io::Result<PathBuf> {
    let mut out = root.to_path_buf();
    for seg in normalized_url_path.split('/').filter(|s| !s.is_empty()) {
        if seg == "." || seg == ".." || seg.contains(['/', '\\', '\0', ':']) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid path segment under --root",
            ));
        }
        let mut comps = Path::new(seg).components();
        match (comps.next(), comps.next()) {
            (Some(Component::Normal(_)), None) => {}
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "non-normal path segment under --root",
                ));
            }
        }
        out.push(seg);
    }
    verify_within_root(root, &out, follow_leaf)?;
    Ok(out)
}

/// Verifies that the deepest existing ancestor of `candidate` canonicalizes inside canonical
/// `root`, preventing symlinks or junctions inside `--root` from redirecting outside it.
pub fn verify_within_root(root: &Path, candidate: &Path, follow_leaf: bool) -> io::Result<()> {
    let canon_root = std::fs::canonicalize(root)?;
    let mut probe = candidate.to_path_buf();
    loop {
        if probe.exists() || std::fs::symlink_metadata(&probe).is_ok() {
            let is_leaf_symlink = probe == candidate
                && std::fs::symlink_metadata(&probe).is_ok_and(|m| m.is_symlink());
            let check_target = if !follow_leaf && is_leaf_symlink {
                probe.parent().unwrap_or(root)
            } else {
                probe.as_path()
            };
            let canon = std::fs::canonicalize(check_target).map_err(|err| {
                if is_leaf_symlink && follow_leaf {
                    io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        format!("cannot resolve symlink inside --root: {err}"),
                    )
                } else {
                    err
                }
            })?;
            if !canon.starts_with(&canon_root) {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "path escapes configured --root via symlink",
                ));
            }
            return Ok(());
        }
        if !probe.pop() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "path outside configured --root",
            ));
        }
    }
}

/// Maps a normalized URL path (`/`, `/C`, `/C/Users/me`, or legacy `/C:`, `/C:/Users/me`) to a
/// Windows path representation. Pure string logic, runnable and tested on both Linux and Windows.
pub fn resolve_windows_url(normalized_url_path: &str) -> io::Result<ResolvedPath> {
    let trimmed = normalized_url_path.trim_start_matches('/');
    if trimmed.is_empty() {
        return Ok(ResolvedPath::WindowsDriveRoot);
    }
    let mut parts = trimmed.split('/');
    let first = parts.next().unwrap_or_default();
    let bytes = first.as_bytes();
    let is_drive = (bytes.len() == 1 && bytes[0].is_ascii_alphabetic())
        || (bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':');
    if is_drive {
        let drive = bytes[0].to_ascii_uppercase() as char;
        let mut win = format!("{drive}:\\");
        let mut first_seg = true;
        for seg in parts.filter(|s| !s.is_empty()) {
            if seg == "." || seg == ".." || seg.contains(['\\', '\0', ':']) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("invalid Windows path segment in {normalized_url_path}"),
                ));
            }
            if !first_seg {
                win.push('\\');
            }
            win.push_str(seg);
            first_seg = false;
        }
        return Ok(ResolvedPath::Fs(PathBuf::from(win)));
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidInput,
        format!(
            "Windows peer paths must start with a drive letter like /C/...: {normalized_url_path}"
        ),
    ))
}

/// Converts a Windows filesystem path (`C:\Users\me`) back into a normalized URL path
/// (`/C/Users/me`, colon-free so Windows clients never confuse a remote drive segment with a
/// local `PrefixComponent` in `Path::join`). Pure string logic, tested on both Linux and Windows.
pub fn windows_os_to_url(path: &str) -> Option<String> {
    let stripped = path.strip_prefix(r"\\?\").unwrap_or(path);
    let bytes = stripped.as_bytes();
    if bytes.len() < 2 || !bytes[0].is_ascii_alphabetic() || bytes[1] != b':' {
        return None;
    }
    let drive = bytes[0].to_ascii_uppercase() as char;
    let rest = stripped[2..].trim_start_matches(['\\', '/']);
    if rest.is_empty() {
        return Some(format!("/{drive}"));
    }
    let mut out = format!("/{drive}");
    for seg in rest.split(['\\', '/']).filter(|s| !s.is_empty()) {
        out.push('/');
        out.push_str(seg);
    }
    Some(out)
}

/// Converts a local peer OS path back into a normalized URL path (accounting for `root_override`).
pub fn os_path_to_url(path: &Path, root_override: Option<&Path>) -> Option<String> {
    if let Some(root) = root_override {
        let rel = path.strip_prefix(root).ok()?;
        let mut out = String::new();
        for comp in rel.components() {
            if let Component::Normal(seg) = comp {
                out.push('/');
                out.push_str(&seg.to_string_lossy());
            }
        }
        return Some(if out.is_empty() { "/".to_owned() } else { out });
    }
    #[cfg(windows)]
    {
        windows_os_to_url(&path.to_string_lossy())
    }
    #[cfg(not(windows))]
    {
        normalize_url_path(&path.to_string_lossy()).ok()
    }
}

/// Lists available Windows drive roots (`C`, `D`, ...) as directory entries (colon-free so
/// Windows clients calling `Path::join(remote_url, name)` never treat a remote drive entry as a
/// local Windows `PrefixComponent` that replaces the base URL).
#[cfg(windows)]
pub fn list_windows_drives() -> Vec<Entry> {
    let mut out = Vec::new();
    for letter in b'A'..=b'Z' {
        let drive = letter as char;
        let root = format!("{drive}:\\");
        if Path::new(&root).exists() {
            out.push(Entry::new(format!("{drive}"), EntryKind::Dir, 0, None, 0));
        }
    }
    out
}

/// Non-Windows stub (unused unless `WindowsDriveRoot` is explicitly queried).
#[cfg(not(windows))]
pub fn list_windows_drives() -> Vec<Entry> {
    let _ = EntryKind::Dir;
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_paths_and_blocks_traversal() {
        assert_eq!(normalize_url_path("/").unwrap(), "/");
        assert_eq!(
            normalize_url_path("/a/b/../c/./日本語/").unwrap(),
            "/a/c/日本語"
        );
        assert_eq!(normalize_url_path("/../../etc").unwrap(), "/etc");
        assert!(normalize_url_path("/bad\0path").is_err());
    }

    #[test]
    fn maps_windows_urls_both_ways() {
        assert_eq!(
            resolve_windows_url("/").unwrap(),
            ResolvedPath::WindowsDriveRoot
        );
        assert_eq!(
            resolve_windows_url("/c").unwrap(),
            ResolvedPath::Fs(PathBuf::from(r"C:\"))
        );
        assert_eq!(
            resolve_windows_url("/c:").unwrap(),
            ResolvedPath::Fs(PathBuf::from(r"C:\"))
        );
        assert_eq!(
            resolve_windows_url("/E/dev/arke_spotcobuild/日本語.txt").unwrap(),
            ResolvedPath::Fs(PathBuf::from(r"E:\dev\arke_spotcobuild\日本語.txt"))
        );
        assert_eq!(
            resolve_windows_url("/E:/dev/arke_spotcobuild/日本語.txt").unwrap(),
            ResolvedPath::Fs(PathBuf::from(r"E:\dev\arke_spotcobuild\日本語.txt"))
        );
        assert!(resolve_windows_url("/not_a_drive/foo").is_err());

        assert_eq!(windows_os_to_url(r"C:\").as_deref(), Some("/C"));
        assert_eq!(
            windows_os_to_url(r"\\?\E:\dev\arke").as_deref(),
            Some("/E/dev/arke")
        );
    }

    #[test]
    fn jails_paths_under_root_override() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        assert_eq!(
            resolve_peer_path("/a/b", Some(root)).unwrap(),
            ResolvedPath::Fs(root.join("a").join("b"))
        );
        assert_eq!(
            resolve_peer_path("/../../escape", Some(root)).unwrap(),
            ResolvedPath::Fs(root.join("escape"))
        );
        // Reject Windows drive-relative (`C:foo`) and ADS (`a:stream`) segments under --root.
        assert!(resolve_peer_path("/C:foo", Some(root)).is_err());
        assert!(resolve_peer_path("/file.txt:ads", Some(root)).is_err());
        assert_eq!(
            os_path_to_url(&root.join("a").join("b"), Some(root)).as_deref(),
            Some("/a/b")
        );
        // Verify symlink escape is blocked.
        #[cfg(unix)]
        {
            let outside = tempfile::tempdir().unwrap();
            std::os::unix::fs::symlink(outside.path(), root.join("escape_link")).unwrap();
            assert!(resolve_peer_path("/escape_link/secret.txt", Some(root)).is_err());
        }
    }

    #[test]
    fn plain_leaf_name_rejects_traversal_and_drive_prefixes() {
        assert!(is_plain_leaf_name("hello.txt"));
        assert!(is_plain_leaf_name("日本語.log"));
        assert!(is_plain_leaf_name("2026-12-30T10:00.log"));
        assert!(!is_plain_leaf_name(""));
        assert!(!is_plain_leaf_name("."));
        assert!(!is_plain_leaf_name(".."));
        assert!(!is_plain_leaf_name("a/b"));
        assert!(!is_plain_leaf_name(r"a\b"));
        assert!(!is_plain_leaf_name("C:foo"));
        assert!(!is_plain_leaf_name("C:"));
    }
}
