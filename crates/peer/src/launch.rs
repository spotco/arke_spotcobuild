// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! Remote peer launch command construction and platform-aware shell quoting.
//!
//! Over SSH `exec`, OpenSSH passes the command string to the remote user's default login shell
//! (POSIX `sh`/`bash`/`zsh` on Linux/macOS, `cmd.exe` or PowerShell on Windows OpenSSH).
//! Rather than injecting untrusted paths into shell commands per operation, the shell is used
//! **only once** at session start to launch `arke-peer --stdio`; every subsequent path, filename,
//! Unicode character, and payload travels over binary length-prefixed stdin/stdout frames.

use std::path::Path;

/// Environment variable overriding the remote `arke-peer` binary path (useful for development,
/// testing temporary peer binaries, or custom installs).
pub const ENV_PEER_BIN: &str = "ARKE_SSH_PEER_BIN";

/// Target shell syntax for remote `ssh exec` invocation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemoteShellKind {
    /// POSIX sh / bash / zsh (Linux, macOS, WSL).
    Posix,
    /// Windows OpenSSH default `cmd.exe` (forbids shell metacharacters).
    WindowsCmd,
    /// Windows OpenSSH PowerShell (`& 'binary' '--stdio' ...` with single-quote escaping).
    PowerShell,
}

/// Configuration for launching the headless peer binary over an SSH `exec` channel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeerLaunchSpec {
    /// Remote binary name or absolute path (default: `"arke-peer"`).
    pub binary: String,
    /// Optional sandbox root passed via `--root` (used in tests and disposable fixtures).
    pub root: Option<String>,
    /// Extra fixed CLI arguments (rare; e.g. diagnostics).
    pub extra_args: Vec<String>,
}

impl Default for PeerLaunchSpec {
    fn default() -> Self {
        let binary = std::env::var(ENV_PEER_BIN)
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "arke-peer".to_owned());
        Self {
            binary,
            root: None,
            extra_args: Vec::new(),
        }
    }
}

impl PeerLaunchSpec {
    /// Creates a spec targeting a specific remote binary path.
    pub fn with_binary(binary: impl Into<String>) -> Self {
        Self {
            binary: binary.into(),
            root: None,
            extra_args: Vec::new(),
        }
    }

    /// Sets an explicit `--root` directory on the peer.
    #[must_use]
    pub fn with_root(mut self, root: impl Into<String>) -> Self {
        self.root = Some(root.into());
        self
    }

    /// Formats the remote `exec` command line for `shell`.
    ///
    /// Rejects NUL bytes, CR, and LF to prevent command injection across shell boundaries.
    pub fn command_line(&self, shell: RemoteShellKind) -> Result<String, &'static str> {
        let mut argv = vec![self.binary.as_str(), "--stdio"];
        if let Some(root) = &self.root {
            argv.push("--root");
            argv.push(root.as_str());
        }
        for arg in &self.extra_args {
            argv.push(arg.as_str());
        }
        for token in &argv {
            if token.contains(['\0', '\r', '\n']) {
                return Err("launch argument contains forbidden control characters");
            }
        }
        let quoted: Vec<String> = argv
            .into_iter()
            .map(|tok| match shell {
                RemoteShellKind::Posix => Ok(quote_posix(tok)),
                RemoteShellKind::WindowsCmd => quote_windows_cmd(tok),
                RemoteShellKind::PowerShell => Ok(quote_powershell(tok)),
            })
            .collect::<Result<Vec<_>, _>>()?;
        if shell == RemoteShellKind::PowerShell && !is_shell_safe_bare(self.binary.as_str()) {
            return Ok(format!("& {}", quoted.join(" ")));
        }
        Ok(quoted.join(" "))
    }

    /// Builds a portable default `exec` command when the remote OS is not yet known ahead of
    /// `Hello`: uses bare `arke-peer --stdio` when there are no special characters (works across
    /// POSIX `sh`, `bash`, `fish`, Windows `cmd.exe`, and Windows `pwsh`), falling back to
    /// platform quoting when a path contains spaces or special characters.
    pub fn default_exec_command(&self) -> Result<String, &'static str> {
        let shell = if looks_like_windows_path(&self.binary)
            || self.root.as_deref().is_some_and(looks_like_windows_path)
        {
            RemoteShellKind::WindowsCmd
        } else {
            RemoteShellKind::Posix
        };
        if is_shell_safe_bare(&self.binary) && self.root.is_none() && self.extra_args.is_empty() {
            return Ok(format!("{} --stdio", self.binary));
        }
        self.command_line(shell)
    }
}

/// Whether `s` consists solely of ASCII characters safe unquoted in POSIX sh, fish, cmd.exe, and
/// PowerShell.
fn is_shell_safe_bare(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'/'))
}

/// Heuristic check for Windows binary/root paths (`C:\...`, `E:/...`, `*.exe`).
fn looks_like_windows_path(s: &str) -> bool {
    let b = s.as_bytes();
    (b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':')
        || s.contains('\\')
        || Path::new(s)
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
}

/// POSIX single-quote escaping (`'` -> `'\''`). Safe under sh, bash, dash, zsh, and ash.
pub fn quote_posix(arg: &str) -> String {
    if is_shell_safe_bare(arg) {
        return arg.to_owned();
    }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('\'');
    for ch in arg.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

/// PowerShell single-quote escaping (`'` -> `''`). Disables variable (`$`) and backtick expansion.
pub fn quote_powershell(arg: &str) -> String {
    if is_shell_safe_bare(arg) {
        return arg.to_owned();
    }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('\'');
    for ch in arg.chars() {
        if ch == '\'' {
            out.push_str("''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

/// Windows `cmd.exe` safe quoting: rejects `cmd.exe` / PowerShell metacharacters (`"`, `%`, `$`,
/// `` ` ``, `&`, `|`, `;`, `<`, `>`, `(`, `)`, `^`, `!`) so custom launch paths cannot inject
/// commands across the shell boundary.
pub fn quote_windows_cmd(arg: &str) -> Result<String, &'static str> {
    if arg.contains([
        '"', '%', '$', '`', '&', '|', ';', '<', '>', '(', ')', '^', '!',
    ]) {
        return Err("Windows launch argument contains forbidden shell metacharacters");
    }
    if !arg.is_empty()
        && arg.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':' | b'\\' | b'/')
        })
    {
        return Ok(arg.to_owned());
    }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        if ch == '\\' {
            backslashes += 1;
        } else {
            for _ in 0..backslashes {
                out.push('\\');
            }
            backslashes = 0;
            out.push(ch);
        }
    }
    for _ in 0..(backslashes * 2) {
        out.push('\\');
    }
    out.push('"');
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_bare_binary_is_cross_shell_safe() {
        let spec = PeerLaunchSpec::with_binary("arke-peer");
        assert_eq!(spec.default_exec_command().unwrap(), "arke-peer --stdio");
    }

    #[test]
    fn quotes_posix_and_windows_paths_safely() {
        let posix =
            PeerLaunchSpec::with_binary("/opt/my peer/arke-peer").with_root("/tmp/it's here");
        assert_eq!(
            posix.command_line(RemoteShellKind::Posix).unwrap(),
            "'/opt/my peer/arke-peer' --stdio --root '/tmp/it'\\''s here'"
        );

        let win = PeerLaunchSpec::with_binary(r"C:\Program Files\Arke\arke-peer.exe")
            .with_root(r"E:\tmp\my dir");
        assert_eq!(
            win.default_exec_command().unwrap(),
            "\"C:\\Program Files\\Arke\\arke-peer.exe\" --stdio --root \"E:\\tmp\\my dir\""
        );
    }

    #[test]
    fn rejects_newlines_nul_and_windows_shell_metacharacters() {
        let bad = PeerLaunchSpec::with_binary("arke-peer\nrm -rf /");
        assert!(bad.default_exec_command().is_err());

        let cmd_inj = PeerLaunchSpec::with_binary(r#"C:\dir\arke-peer.exe" & calc"#);
        assert!(cmd_inj.command_line(RemoteShellKind::WindowsCmd).is_err());

        let ps = PeerLaunchSpec::with_binary(r"C:\Program Files\Arke\arke-peer.exe");
        assert_eq!(
            ps.command_line(RemoteShellKind::PowerShell).unwrap(),
            "& 'C:\\Program Files\\Arke\\arke-peer.exe' --stdio"
        );
    }
}
