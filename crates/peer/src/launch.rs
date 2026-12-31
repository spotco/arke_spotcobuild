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
    ///
    /// - When targeting Windows (`WindowsCmd` or `PowerShell`):
    ///   - If every token is strictly bare cross-shell (`[A-Za-z0-9._:/-]+`, no `\`, no spaces,
    ///     no metacharacters), emits bare unquoted tokens (works in `cmd.exe`, PowerShell, and
    ///     POSIX `sh` alike, and passes safely through Windows `.bat` `%*` wrappers).
    ///   - Otherwise, emits `powershell.exe -NoLogo -NoProfile -NonInteractive -EncodedCommand
    ///     <base64-utf16le>` running `& '<binary>' '--stdio' ...; exit $LASTEXITCODE`, whose wire
    ///     representation is 6 space-free ASCII tokens containing zero quotes or `&`.
    /// - When targeting POSIX:
    ///   - Any token outside `[A-Za-z0-9._/-]+` (including `\`, spaces, `$`, `;`, `'`, etc.) is
    ///     unconditionally POSIX single-quoted (`'...'`, escaping `'` as `'\''`).
    pub fn command_line(&self, shell: RemoteShellKind) -> Result<String, &'static str> {
        let mut argv = vec![self.binary.as_str(), "--stdio"];
        if let Some(root) = &self.root {
            argv.push("--root");
            argv.push(root.as_str());
        }
        for arg in &self.extra_args {
            argv.push(arg.as_str());
        }
        if self.binary.is_empty() {
            return Err("peer binary path cannot be empty");
        }
        for token in &argv {
            if token.contains(['\0', '\r', '\n']) {
                return Err("launch argument contains forbidden control characters");
            }
        }
        match shell {
            RemoteShellKind::Posix => {
                let quoted: Vec<String> = argv.into_iter().map(quote_posix).collect();
                Ok(quoted.join(" "))
            }
            RemoteShellKind::WindowsCmd | RemoteShellKind::PowerShell => {
                if argv.iter().all(|tok| is_windows_cross_shell_bare(tok)) {
                    return Ok(argv.join(" "));
                }
                Ok(encode_powershell_exec(&argv))
            }
        }
    }

    /// Builds a portable default `exec` command when the remote OS is not explicitly pinned:
    /// - If every token is strictly POSIX-bare (`[A-Za-z0-9._/-]+`, e.g. `arke-peer --stdio`),
    ///   emits bare unquoted tokens that work across POSIX `sh`/`bash`/`zsh`/`fish`, Windows
    ///   `cmd.exe`, and Windows PowerShell.
    /// - Otherwise picks Windows (`WindowsCmd` -> bare `[A-Za-z0-9._:/-]+` or PowerShell
    ///   `-EncodedCommand`) if `binary` or `root` looks like a Windows path, else POSIX quoting.
    pub fn default_exec_command(&self) -> Result<String, &'static str> {
        let shell = if looks_like_windows_path(&self.binary)
            || self.root.as_deref().is_some_and(looks_like_windows_path)
        {
            RemoteShellKind::WindowsCmd
        } else {
            RemoteShellKind::Posix
        };
        self.command_line(shell)
    }
}

/// Strict bare token class safe unquoted across POSIX `sh`/`fish`, Windows `cmd.exe`, and
/// PowerShell (`\` is explicitly excluded because POSIX treats it as an escape character).
fn is_shell_safe_bare(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'/'))
}

/// Strict bare token class safe unquoted across Windows `cmd.exe`, PowerShell, and `.bat` `%*`
/// wrappers (allows `:` for drive letters like `C:/Arke/arke-peer.exe`, still excludes `\`,
/// spaces, quotes, and all shell metacharacters).
fn is_windows_cross_shell_bare(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'/' | b':'))
}

/// Encodes `argv` into a 6-token space-free PowerShell `-EncodedCommand` invocation:
/// `powershell.exe -NoLogo -NoProfile -NonInteractive -EncodedCommand <base64-utf16le>`.
///
/// The decoded UTF-16LE script explicitly invokes `& '<binary>' '<arg1>' ...; exit $LASTEXITCODE`
/// with every token single-quoted (`'` -> `''`), working identically regardless of whether the
/// remote Windows OpenSSH `DefaultShell` is `cmd.exe` or PowerShell and passing cleanly through
/// `.bat` `%*` launchers with zero quotes or `&` on the outer command line.
pub fn encode_powershell_exec(argv: &[&str]) -> String {
    let quoted: Vec<String> = argv
        .iter()
        .map(|tok| quote_powershell_always(tok))
        .collect();
    let mut script = format!("& {}; exit $LASTEXITCODE", quoted.join(" "));
    // Pad with 0..=2 trailing ASCII spaces so UTF-16LE byte length is a multiple of 3 (6 bytes).
    // This guarantees Base64 output contains ZERO `=` padding characters, which Windows `cmd.exe`
    // otherwise treats as argument delimiters when batch wrappers forward positional args (%2..%9).
    while !script.encode_utf16().count().is_multiple_of(3) {
        script.push(' ');
    }
    let encoded = base64_utf16le(&script);
    format!("powershell.exe -NoLogo -NoProfile -NonInteractive -EncodedCommand {encoded}")
}

/// Always single-quotes `arg` for PowerShell (`'` -> `''`), disabling `$` and backtick expansion.
fn quote_powershell_always(arg: &str) -> String {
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

/// Encodes a UTF-8 Rust string as standard Base64 of its UTF-16LE code units (zero external deps).
fn base64_utf16le(s: &str) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut bytes = Vec::with_capacity(s.len() * 2);
    for unit in s.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(chunk.get(1).copied().unwrap_or(0));
        let b2 = u32::from(chunk.get(2).copied().unwrap_or(0));
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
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

    fn decode_base64_utf16le(b64: &str) -> String {
        fn val(c: u8) -> u8 {
            match c {
                b'A'..=b'Z' => c - b'A',
                b'a'..=b'z' => c - b'a' + 26,
                b'0'..=b'9' => c - b'0' + 52,
                b'+' => 62,
                b'/' => 63,
                other => {
                    assert_eq!(other, b'A', "invalid base64 byte");
                    0
                }
            }
        }
        let b = b64.as_bytes();
        assert_eq!(b.len() % 4, 0);
        let mut raw = Vec::with_capacity(b.len() * 3 / 4);
        let (chunks, rem) = b.as_chunks::<4>();
        assert!(rem.is_empty());
        for chunk in chunks {
            let v0 = u32::from(val(chunk[0]));
            let v1 = u32::from(val(chunk[1]));
            let v2 = if chunk[2] == b'=' {
                0
            } else {
                u32::from(val(chunk[2]))
            };
            let v3 = if chunk[3] == b'=' {
                0
            } else {
                u32::from(val(chunk[3]))
            };
            let n = (v0 << 18) | (v1 << 12) | (v2 << 6) | v3;
            raw.push(((n >> 16) & 0xFF) as u8);
            if chunk[2] != b'=' {
                raw.push(((n >> 8) & 0xFF) as u8);
            }
            if chunk[3] != b'=' {
                raw.push((n & 0xFF) as u8);
            }
        }
        let (pairs, rem2) = raw.as_chunks::<2>();
        assert!(rem2.is_empty());
        let units: Vec<u16> = pairs
            .iter()
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16(&units).unwrap()
    }

    #[test]
    fn default_bare_binary_is_cross_shell_safe() {
        let spec = PeerLaunchSpec::with_binary("arke-peer");
        assert_eq!(spec.default_exec_command().unwrap(), "arke-peer --stdio");

        // Forward-slash Windows path with no spaces is also bare cross-shell safe.
        let win_bare =
            PeerLaunchSpec::with_binary("C:/Arke/arke-peer.exe").with_root("C:/Temp/arke-test");
        assert_eq!(
            win_bare.default_exec_command().unwrap(),
            "C:/Arke/arke-peer.exe --stdio --root C:/Temp/arke-test"
        );
    }

    #[test]
    fn quotes_posix_and_windows_paths_safely() {
        let posix =
            PeerLaunchSpec::with_binary("/opt/my peer/arke-peer").with_root("/tmp/it's\\here$1");
        assert_eq!(
            posix.command_line(RemoteShellKind::Posix).unwrap(),
            "'/opt/my peer/arke-peer' --stdio --root '/tmp/it'\\''s\\here$1'"
        );

        // Non-bare Windows path (spaces / backslashes / quotes) uses PowerShell -EncodedCommand
        // with explicit `&` invocation and `exit $LASTEXITCODE` propagation (zero quotes or `&`
        // on the outer wire command line!).
        let win = PeerLaunchSpec::with_binary(r"C:\Program Files (x86)\Arke\arke-peer.exe")
            .with_root(r"E:\tmp\my'dir");
        let cmd = win.default_exec_command().unwrap();
        let tokens: Vec<&str> = cmd.split_whitespace().collect();
        assert_eq!(tokens.len(), 6);
        assert_eq!(
            &tokens[..5],
            &[
                "powershell.exe",
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-EncodedCommand",
            ]
        );
        assert!(
            !cmd.contains(['"', '&', '|', '<', '>', '^', '%', '!', '(', ')', '=']),
            "encoded command must contain zero cmd.exe metacharacters or '=' padding: {cmd}"
        );
        let decoded = decode_base64_utf16le(tokens[5]);
        assert_eq!(
            decoded.trim_end(),
            "& 'C:\\Program Files (x86)\\Arke\\arke-peer.exe' '--stdio' '--root' 'E:\\tmp\\my''dir'; exit $LASTEXITCODE"
        );
    }

    #[test]
    fn rejects_newlines_nul_and_windows_shell_metacharacters() {
        let bad = PeerLaunchSpec::with_binary("arke-peer\nrm -rf /");
        assert!(bad.default_exec_command().is_err());

        let bad_nul = PeerLaunchSpec::with_binary("arke-peer\0");
        assert!(bad_nul.default_exec_command().is_err());

        assert!(quote_windows_cmd(r#"C:\dir\arke-peer.exe" & calc"#).is_err());
    }
}
