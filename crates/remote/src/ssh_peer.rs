// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! SSH `exec` transports for headless `arke-peer` sessions (`arke-ssh://`):
//!
//! 1. **Configured command launcher** ([`spawn_command_peer`]): spawns the user-configured SSH
//!    launcher from `ssh-peers.json` (e.g. `sptmp2_network_computers/ssh/unix/spzeni.sh`,
//!    `F:\dev\sptmp2_network_computers\ssh\win\asus2025.bat`, or `ssh -T ...`) with strict
//!    cross-platform process-tree containment (Unix process groups / Windows `CreateProcessW`
//!    with `CREATE_SUSPENDED` + `STARTUPINFOEXW` `PROC_THREAD_ATTRIBUTE_HANDLE_LIST` +
//!    `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`), zero console flash, and immediate `abort_handle`.
//! 2. **Direct `russh` `exec` channel** ([`connect_russh_peer`]): reuses Arke's audited `russh`
//!    handshake, `KnownHosts`, and `SshAuth` when explicitly opted in (`allow_direct_russh`).

use std::io::{self, Read, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use arke_core::remote::RemoteUrl;
use arke_peer::client::{AbortHandle, PeerStream};
use arke_peer::launch::PeerLaunchSpec;
use parking_lot::Mutex;
use russh::ChannelMsg;

use crate::error::{RemoteError, RemoteResult};
use crate::known_hosts::KnownHosts;
use crate::peer_config::ResolvedPeerConfig;
use crate::sftp::{self, SshAuth};

/// Bounded channel depth between the async `russh` channel pump and blocking `Read`/`Write`.
const CHANNEL_QUEUE_CAP: usize = 64;
/// Maximum retained `stderr` tail bytes kept for handshake/disconnect diagnostics.
const MAX_STDERR_TAIL: usize = 4096;
/// Timeout for opening and starting the SSH `exec` channel.
const EXEC_TIMEOUT: Duration = Duration::from_secs(15);

/// Blocking `Read` adapter over a `tokio::sync::mpsc` byte-chunk receiver (called on `PeerClient`'s
/// dedicated reader thread, never on a tokio worker thread).
struct MpscReader {
    rx: tokio::sync::mpsc::Receiver<Vec<u8>>,
    buf: Vec<u8>,
    pos: usize,
}

impl Read for MpscReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        while self.pos >= self.buf.len() {
            match self.rx.blocking_recv() {
                Some(chunk) => {
                    self.buf = chunk;
                    self.pos = 0;
                }
                None => return Ok(0),
            }
        }
        let avail = &self.buf[self.pos..];
        let n = avail.len().min(out.len());
        out[..n].copy_from_slice(&avail[..n]);
        self.pos += n;
        Ok(n)
    }
}

/// Blocking `Write` adapter over a bounded `flume` byte-chunk sender.
struct FlumeWriter {
    tx: flume::Sender<Vec<u8>>,
}

impl Write for FlumeWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if data.is_empty() {
            return Ok(0);
        }
        self.tx.send(data.to_vec()).map_err(|_closed| {
            io::Error::new(io::ErrorKind::BrokenPipe, "SSH peer channel closed")
        })?;
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Strips ANSI escape sequences, control characters, and common credential patterns before
/// logging or surfacing peer launcher stderr diagnostics.
fn sanitize_stderr_text(raw: &str) -> String {
    let mut cleaned = String::with_capacity(raw.len().min(256));
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            if chars.peek() == Some(&'[') {
                let _ = chars.next();
                for c in chars.by_ref() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            }
            continue;
        }
        if ch == '\n' || ch == '\t' || !ch.is_control() {
            cleaned.push(ch);
        }
    }
    let mut out = String::with_capacity(cleaned.len());
    for (idx, word) in cleaned.split_whitespace().enumerate() {
        if idx > 0 {
            out.push(' ');
        }
        let lower = word.to_ascii_lowercase();
        if lower.starts_with("password=")
            || lower.starts_with("passwd=")
            || lower.starts_with("token=")
            || lower.starts_with("secret=")
            || lower.starts_with("apikey=")
            || lower.starts_with("api_key=")
            || lower.starts_with("bearer")
            || lower.starts_with("authorization:")
        {
            if let Some((k, _)) = word.split_once('=') {
                out.push_str(k);
                out.push_str("=<redacted>");
            } else {
                out.push_str("<redacted>");
            }
        } else if let Some(scheme_pos) = word.find("://")
            && let Some(at_rel) = word[scheme_pos + 3..].find('@')
            && word[scheme_pos + 3..scheme_pos + 3 + at_rel].contains(':')
        {
            out.push_str(&word[..scheme_pos + 3]);
            out.push_str("<redacted>@");
            out.push_str(&word[scheme_pos + 3 + at_rel + 1..]);
        } else {
            out.push_str(word);
        }
    }
    out
}

fn append_stderr(tail: &Mutex<String>, bytes: &[u8]) {
    let text = String::from_utf8_lossy(bytes);
    let mut sanitized_chunk = String::new();
    for line in text.lines() {
        let cleaned = sanitize_stderr_text(line);
        if !cleaned.is_empty() {
            log::debug!("ssh-peer stderr: {cleaned}");
            if !sanitized_chunk.is_empty() {
                sanitized_chunk.push('\n');
            }
            sanitized_chunk.push_str(&cleaned);
        }
    }
    if sanitized_chunk.is_empty() {
        return;
    }
    let mut guard = tail.lock();
    if !guard.is_empty() {
        guard.push('\n');
    }
    guard.push_str(&sanitized_chunk);
    if guard.len() > MAX_STDERR_TAIL {
        let drop_to = guard.len() - MAX_STDERR_TAIL;
        let boundary = (drop_to..guard.len())
            .find(|&i| guard.is_char_boundary(i))
            .unwrap_or(guard.len());
        guard.drain(..boundary);
    }
}

/// Connects via `russh`, verifies the host key, authenticates, executes `launch` on an SSH
/// session channel, and returns a [`PeerStream`] with strict `stdout`/`stderr` separation.
#[expect(
    clippy::too_many_lines,
    reason = "SSH channel exec plus non-blocking duplex stdout/stderr/stdin pump loop"
)]
pub(crate) async fn connect_russh_peer(
    url: &RemoteUrl,
    auth: &SshAuth,
    known: Arc<KnownHosts>,
    launch: &PeerLaunchSpec,
) -> RemoteResult<PeerStream> {
    let cmd = launch
        .default_exec_command()
        .map_err(|msg| RemoteError::Server(msg.to_owned()))?;
    let handle = sftp::connect_ssh(url, auth, known).await?;
    let mut channel = tokio::time::timeout(EXEC_TIMEOUT, async {
        let ch = handle
            .channel_open_session()
            .await
            .map_err(sftp::ssh_error)?;
        ch.exec(true, cmd.as_bytes())
            .await
            .map_err(sftp::ssh_error)?;
        Ok::<_, RemoteError>(ch)
    })
    .await
    .unwrap_or(Err(RemoteError::Timeout))?;

    let (in_tx, in_rx) = tokio::sync::mpsc::channel::<Vec<u8>>(CHANNEL_QUEUE_CAP);
    let (out_tx, out_rx) = flume::bounded::<Vec<u8>>(CHANNEL_QUEUE_CAP);
    let (abort_tx, mut abort_rx) = tokio::sync::oneshot::channel::<()>();
    let abort_slot = Arc::new(Mutex::new(Some(abort_tx)));
    let abort_handle: AbortHandle = Arc::new(move || {
        let tx = abort_slot.lock().take();
        if let Some(tx) = tx {
            let _ = tx.send(());
        }
    });
    let stderr_tail = Arc::new(Mutex::new(String::new()));
    let stderr_pump = Arc::clone(&stderr_tail);
    let origin = url.origin();

    // Pump SSH channel stdout/stderr/stdin on the existing tokio runtime. Using `pending_in` +
    // `in_tx.reserve()` guarantees outbound `Cancel`/control frames on `out_rx` are NEVER blocked
    // even when inbound stdout backpressure fills `in_tx` to capacity.
    tokio::spawn(async move {
        let _handle = handle;
        let mut pending_in: Option<Vec<u8>> = None;
        loop {
            tokio::select! {
                _ = &mut abort_rx => {
                    let _ = channel.eof().await;
                    let _ = channel.close().await;
                    break;
                }
                msg = channel.wait(), if pending_in.is_none() => {
                    match msg {
                        Some(ChannelMsg::Data { data }) => {
                            let bytes = data.to_vec();
                            match in_tx.try_send(bytes) {
                                Ok(()) => {}
                                Err(tokio::sync::mpsc::error::TrySendError::Full(bytes)) => {
                                    pending_in = Some(bytes);
                                }
                                Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) => {
                                    let _ = channel.close().await;
                                    break;
                                }
                            }
                        }
                        Some(ChannelMsg::ExtendedData { data, ext }) => {
                            if ext == 1 {
                                append_stderr(&stderr_pump, data.as_ref());
                            }
                        }
                        Some(ChannelMsg::Eof | ChannelMsg::Close) | None => {
                            if let Some(bytes) = pending_in.take() {
                                let _ = in_tx.send(bytes).await;
                            }
                            break;
                        }
                        Some(ChannelMsg::ExitStatus { exit_status }) => {
                            if exit_status != 0 {
                                log::info!("{origin}: arke-peer exited with status {exit_status}");
                            }
                        }
                        Some(_) => {}
                    }
                }
                permit = in_tx.reserve(), if pending_in.is_some() => {
                    if let Ok(permit) = permit {
                        if let Some(bytes) = pending_in.take() {
                            permit.send(bytes);
                        }
                    } else {
                        let _ = channel.close().await;
                        break;
                    }
                }
                chunk = out_rx.recv_async() => {
                    if let Ok(bytes) = chunk {
                        if channel.data(&bytes[..]).await.is_err() {
                            break;
                        }
                    } else {
                        let _ = channel.eof().await;
                        let _ = channel.close().await;
                        break;
                    }
                }
            }
        }
    });

    Ok(PeerStream {
        reader: Box::new(MpscReader {
            rx: in_rx,
            buf: Vec::new(),
            pos: 0,
        }),
        writer: Box::new(FlumeWriter { tx: out_tx }),
        stderr_tail: Some(stderr_tail),
        abort_handle: Some(abort_handle),
    })
}

// ─── Configured Command Launcher (sptmp2_network_computers compatible)

/// Whether `program` looks like a relative filesystem path (contains a separator or starts with
/// `.`) rather than a bare executable name looked up on `PATH`.
fn is_relative_path_command(program: &str) -> bool {
    !Path::new(program).is_absolute()
        && (program.contains('/') || program.contains('\\') || program.starts_with('.'))
}

/// Anchors any relative path `program` unconditionally against `config_dir`, refusing execution
/// if no trusted `config_dir` exists (never falling back to untrusted process CWD).
fn anchor_program(program: String, config_dir: Option<&Path>) -> io::Result<String> {
    if is_relative_path_command(&program) {
        let Some(dir) = config_dir else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "relative peer launcher path requires a config file directory (process CWD is never trusted)",
            ));
        };
        return Ok(dir.join(&program).to_string_lossy().into_owned());
    }
    Ok(program)
}

/// Resolves `(program, launcher_args)` for `cfg`:
/// - When `cfg.args` is non-empty, `cfg.command` is treated verbatim as the executable path (never
///   tokenized) so paths with spaces like `C:\Program Files (x86)\Tools\spzeni.bat` work reliably
///   even before the file exists.
/// - When `cfg.args` is empty, if `cfg.command` is an absolute existing file path (or an existing
///   file relative to `cfg.config_dir`), it is used directly without splitting; otherwise it is
///   tokenized with a deterministic zero-shell-expansion parser.
/// - Any relative path program (containing `/`, `\`, or leading `.`) is unconditionally anchored
///   to `cfg.config_dir` and NEVER resolved against untrusted process CWD.
/// Resolves an arbitrary launcher command + optional explicit args, anchoring relative paths to
/// `config_dir` (never process CWD) and deterministically tokenizing `command` when `args` is empty.
pub(crate) fn resolve_launcher_argv(
    command: &str,
    args: &[String],
    config_dir: Option<&Path>,
) -> io::Result<(String, Vec<String>)> {
    if !args.is_empty() {
        let program = anchor_program(command.to_owned(), config_dir)?;
        return Ok((program, args.to_vec()));
    }
    // Check absolute path or config_dir-anchored file directly (never probe process CWD!).
    let raw_path = Path::new(command);
    if raw_path.is_absolute() && raw_path.is_file() {
        return Ok((command.to_owned(), Vec::new()));
    }
    if !raw_path.is_absolute()
        && let Some(dir) = config_dir
    {
        let joined = dir.join(raw_path);
        if joined.is_file() {
            return Ok((joined.to_string_lossy().into_owned(), Vec::new()));
        }
    }
    let mut tokens = tokenize_command_line(command)?;
    if tokens.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "peer launcher command is empty",
        ));
    }
    let program = anchor_program(tokens.remove(0), config_dir)?;
    Ok((program, tokens))
}

/// Resolves the configured peer's launcher command and arguments (`command` + `args`),
/// anchoring relative paths to `cfg.config_dir` (never process CWD).
pub fn resolve_command_argv(cfg: &ResolvedPeerConfig) -> io::Result<(String, Vec<String>)> {
    resolve_launcher_argv(&cfg.command, &cfg.args, cfg.config_dir.as_deref())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Quote {
    Single,
    Double,
}

/// Deterministic zero-shell-expansion command-line tokenizer supporting single and double quotes
/// while preserving Windows backslashes except `\"` inside double quotes.
pub fn tokenize_command_line(input: &str) -> io::Result<Vec<String>> {
    if input.contains(['\0', '\r', '\n']) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "command contains forbidden control characters",
        ));
    }
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut in_token = false;
    let mut quote: Option<Quote> = None;
    let mut chars = input.chars().peekable();

    while let Some(ch) = chars.next() {
        match quote {
            Some(Quote::Single) => {
                if ch == '\'' {
                    quote = None;
                } else {
                    cur.push(ch);
                }
            }
            Some(Quote::Double) => {
                if ch == '"' {
                    quote = None;
                } else if ch == '\\' && chars.peek() == Some(&'"') {
                    let _ = chars.next();
                    cur.push('"');
                } else {
                    cur.push(ch);
                }
            }
            None => match ch {
                '\'' => {
                    quote = Some(Quote::Single);
                    in_token = true;
                }
                '"' => {
                    quote = Some(Quote::Double);
                    in_token = true;
                }
                c if c.is_whitespace() => {
                    if in_token {
                        tokens.push(std::mem::take(&mut cur));
                        in_token = false;
                    }
                }
                other => {
                    cur.push(other);
                    in_token = true;
                }
            },
        }
    }
    if quote.is_some() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "unterminated quote in peer launcher command",
        ));
    }
    if in_token {
        tokens.push(cur);
    }
    Ok(tokens)
}

/// Whether `program` is a Windows batch script (`.bat` or `.cmd`, case-insensitive).
#[must_use]
pub fn is_windows_batch_script(program: &str) -> bool {
    Path::new(program)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("bat") || ext.eq_ignore_ascii_case("cmd"))
}

/// Validates and builds the `cmd.exe /d /c` command line for a Windows `.bat`/`.cmd` launcher.
///
/// - Allows `(` and `)` inside the quoted `.bat` path (e.g. `C:\Program Files (x86)\...`),
///   rejecting `" & | < > ^ % ! \r \n \0`.
/// - Rejects all `cmd.exe` metacharacters (`" & | < > ^ % ! ( ) \r \n \0`) across forwarded
///   `launcher_args` and `remote_cmd`, AND rejects whitespace inside individual `launcher_args`
///   so `%*` inside `.bat` scripts never mis-splits arguments.
pub fn format_windows_batch_cmdline(
    comspec: &str,
    bat_path: &str,
    launcher_args: &[String],
    remote_cmd: &str,
) -> io::Result<String> {
    if comspec.is_empty() || comspec.contains(['"', '\0', '\r', '\n']) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid ComSpec path",
        ));
    }
    if bat_path.is_empty()
        || bat_path.contains(['"', '&', '|', '<', '>', '^', '%', '!', '\0', '\r', '\n'])
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Windows .bat/.cmd path contains forbidden cmd.exe metacharacters",
        ));
    }
    let mut tail_parts: Vec<&str> = Vec::with_capacity(launcher_args.len() + 1);
    for arg in launcher_args {
        if arg.is_empty()
            || arg.chars().any(char::is_whitespace)
            || arg.contains([
                '"', '&', '|', '<', '>', '^', '%', '!', '(', ')', '\0', '\r', '\n',
            ])
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Windows .bat/.cmd launcher args cannot contain whitespace or cmd.exe metacharacters",
            ));
        }
        tail_parts.push(arg.as_str());
    }
    if remote_cmd.is_empty()
        || remote_cmd.contains([
            '"', '&', '|', '<', '>', '^', '%', '!', '(', ')', '\0', '\r', '\n',
        ])
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "remote peer command contains forbidden cmd.exe metacharacters for .bat/.cmd launcher",
        ));
    }
    tail_parts.push(remote_cmd);
    let joined = tail_parts.join(" ");
    // `cmd.exe /d /c` strips the outermost pair of double quotes when more than two quotes appear:
    // `"{comspec}" /d /c ""{bat_path}" {joined}"` preserves spaces & `(x86)` inside `{bat_path}`
    // while forwarding `{joined}` verbatim to `%*`.
    Ok(format!("\"{comspec}\" /d /c \"\"{bat_path}\" {joined}\""))
}

/// Spawns a configured SSH peer launcher (`sptmp2_network_computers` `.sh`/`.bat`/`.cmd` or `ssh`)
/// with strict process-tree containment, zero console flash on Windows, stderr draining, and an
/// immediate `abort_handle`.
pub fn spawn_command_peer(cfg: &ResolvedPeerConfig) -> io::Result<PeerStream> {
    let (program, launcher_args) = resolve_command_argv(cfg)?;
    let remote_cmd = cfg
        .remote_shell
        .format_launch(&cfg.launch)
        .map_err(|msg| io::Error::new(io::ErrorKind::InvalidInput, msg))?;

    #[cfg(unix)]
    {
        spawn_command_peer_unix(&program, &launcher_args, &remote_cmd, &cfg.env)
    }
    #[cfg(windows)]
    {
        spawn_command_peer_windows(&program, &launcher_args, &remote_cmd, &cfg.env)
    }
}

#[cfg(unix)]
fn spawn_command_peer_unix(
    program: &str,
    launcher_args: &[String],
    remote_cmd: &str,
    extra_env: &[(String, String)],
) -> io::Result<PeerStream> {
    use std::os::unix::process::CommandExt as _;

    let mut cmd = Command::new(program);
    cmd.args(launcher_args)
        .arg(remote_cmd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // Put launcher + grandchildren (`python3` -> `ssh`) in a dedicated process group so
        // `abort_handle` and `Drop` cleanly terminate the entire tree via `kill(-pgid, ...)`.
        .process_group(0);
    for (k, v) in extra_env {
        cmd.env(k, v);
    }

    let mut child = cmd.spawn()?;
    let pgid = child.id();
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| io::Error::other("child stdin unavailable"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("child stdout unavailable"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| io::Error::other("child stderr unavailable"))?;

    let stderr_tail = Arc::new(Mutex::new(String::new()));
    let stderr_bg = Arc::clone(&stderr_tail);
    if let Err(err) = std::thread::Builder::new()
        .name("peer-proc-stderr".into())
        .spawn(move || drain_stderr(stderr, &stderr_bg))
    {
        drop(stdin);
        kill_unix_process_group(pgid, libc::SIGKILL);
        let _ = child.wait();
        return Err(err);
    }

    let child_slot = Arc::new(Mutex::new(Some(child)));
    let reaped = Arc::new(AtomicBool::new(false));
    let aborted = Arc::new(AtomicBool::new(false));
    let aborted_hook = Arc::clone(&aborted);
    let child_for_abort = Arc::clone(&child_slot);
    let reaped_for_abort = Arc::clone(&reaped);
    let abort_handle: AbortHandle = Arc::new(move || {
        if !aborted_hook.swap(true, Ordering::AcqRel) {
            {
                let mut guard = child_for_abort.lock();
                if !reaped_for_abort.load(Ordering::Acquire)
                    && let Some(ch) = guard.as_mut()
                {
                    if matches!(ch.try_wait(), Ok(Some(_))) {
                        reaped_for_abort.store(true, Ordering::Release);
                        guard.take();
                        drop(guard);
                        return;
                    }
                    kill_unix_process_group(pgid, libc::SIGTERM);
                }
                drop(guard);
            }
            let child_kill = Arc::clone(&child_for_abort);
            let reaped_kill = Arc::clone(&reaped_for_abort);
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(300));
                let mut guard = child_kill.lock();
                if reaped_kill.load(Ordering::Acquire) {
                    return;
                }
                if let Some(ch) = guard.as_mut() {
                    if matches!(ch.try_wait(), Ok(Some(_))) {
                        reaped_kill.store(true, Ordering::Release);
                        guard.take();
                        drop(guard);
                        return;
                    }
                    // Child still un-reaped -> PGID is still uniquely owned by our child group.
                    kill_unix_process_group(pgid, libc::SIGKILL);
                }
                drop(guard);
            });
        }
    });

    Ok(PeerStream {
        reader: Box::new(stdout),
        writer: Box::new(UnixChildStdinGuard {
            stdin: Some(stdin),
            child: child_slot,
            reaped,
            pgid,
            aborted,
        }),
        stderr_tail: Some(stderr_tail),
        abort_handle: Some(abort_handle),
    })
}

#[cfg(unix)]
fn kill_unix_process_group(pgid: u32, signal: libc::c_int) {
    if let Ok(pid) = libc::pid_t::try_from(pgid)
        && pid > 0
    {
        // SAFETY: sending a signal to our dedicated child process group (`-pid`) is safe and
        // cannot affect unrelated processes because `process_group(0)` created a fresh PGID and
        // callers verify the child has not yet been reaped.
        unsafe {
            libc::kill(-pid, signal);
        }
    }
}

#[cfg(unix)]
struct UnixChildStdinGuard {
    stdin: Option<std::process::ChildStdin>,
    child: Arc<Mutex<Option<Child>>>,
    reaped: Arc<AtomicBool>,
    pgid: u32,
    aborted: Arc<AtomicBool>,
}

#[cfg(unix)]
impl Write for UnixChildStdinGuard {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.stdin
            .as_mut()
            .ok_or_else(|| io::Error::new(io::ErrorKind::BrokenPipe, "stdin closed"))?
            .write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stdin
            .as_mut()
            .ok_or_else(|| io::Error::new(io::ErrorKind::BrokenPipe, "stdin closed"))?
            .flush()
    }
}

#[cfg(unix)]
impl Drop for UnixChildStdinGuard {
    fn drop(&mut self) {
        drop(self.stdin.take());
        let try_reap = || -> bool {
            let mut guard = self.child.lock();
            if self.reaped.load(Ordering::Acquire) {
                return true;
            }
            let Some(ch) = guard.as_mut() else {
                self.reaped.store(true, Ordering::Release);
                return true;
            };
            if matches!(ch.try_wait(), Ok(None)) {
                false
            } else {
                self.reaped.store(true, Ordering::Release);
                guard.take();
                true
            }
        };

        let wait_limit = if self.aborted.load(Ordering::Acquire) {
            Duration::from_millis(250)
        } else {
            Duration::from_secs(2)
        };
        let deadline = Instant::now() + wait_limit;
        while Instant::now() < deadline {
            if try_reap() {
                return;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        {
            let mut guard = self.child.lock();
            if !self.reaped.load(Ordering::Acquire)
                && let Some(ch) = guard.as_mut()
            {
                if matches!(ch.try_wait(), Ok(Some(_))) {
                    self.reaped.store(true, Ordering::Release);
                    guard.take();
                    drop(guard);
                    return;
                }
                kill_unix_process_group(self.pgid, libc::SIGTERM);
            }
            drop(guard);
        }
        let term_deadline = Instant::now() + Duration::from_millis(500);
        while Instant::now() < term_deadline {
            if try_reap() {
                return;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        let mut guard = self.child.lock();
        if !self.reaped.load(Ordering::Acquire)
            && let Some(mut ch) = guard.take()
        {
            kill_unix_process_group(self.pgid, libc::SIGKILL);
            let _ = ch.wait();
            self.reaped.store(true, Ordering::Release);
        }
    }
}

// ─── Windows Process-Tree Containment (CreateProcessW + STARTUPINFOEXW + JobObject)

#[cfg(windows)]
fn format_windows_exe_cmdline(program: &str, args: &[String]) -> String {
    let mut parts = Vec::with_capacity(args.len() + 1);
    parts.push(quote_win32_arg(program));
    for arg in args {
        parts.push(quote_win32_arg(arg));
    }
    parts.join(" ")
}

#[cfg(windows)]
fn quote_win32_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.chars().any(|c| c.is_whitespace() || c == '"') {
        return arg.to_owned();
    }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        if ch == '\\' {
            backslashes += 1;
        } else if ch == '"' {
            for _ in 0..=(backslashes * 2) {
                out.push('\\');
            }
            out.push('"');
            backslashes = 0;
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
    out
}

/// Resolves a non-batch Windows executable to an absolute path WITHOUT searching the current
/// working directory (searches explicit absolute path, Arke exe dir, `System32`, `Windows`, and
/// non-relative `PATH` entries with `PATHEXT` fallback). Passing the resolved absolute path as
/// `lpApplicationName` prevents Win32 `CreateProcessW(NULL, ...)` CWD hijacking.
#[cfg(windows)]
fn resolve_windows_executable_no_cwd(program: &str) -> io::Result<String> {
    use std::path::PathBuf;
    let raw = Path::new(program);
    if raw.is_absolute() {
        if raw.is_file() {
            return Ok(program.to_owned());
        }
        if raw.extension().is_none() {
            let with_exe = raw.with_extension("exe");
            if with_exe.is_file() {
                return Ok(with_exe.to_string_lossy().into_owned());
            }
        }
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("peer launcher executable not found: {program}"),
        ));
    }

    let mut search_dirs: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        search_dirs.push(dir.to_path_buf());
    }
    if let Some(sys_root) = std::env::var_os("SystemRoot") {
        let root = PathBuf::from(sys_root);
        search_dirs.push(root.join("System32"));
        search_dirs.push(root);
    }
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            if dir.is_absolute() {
                search_dirs.push(dir);
            }
        }
    }

    let has_ext = raw.extension().is_some();
    let exts: Vec<String> = if has_ext {
        vec![String::new()]
    } else {
        std::env::var("PATHEXT")
            .ok()
            .map(|v| {
                v.split(';')
                    .filter(|s| {
                        !s.is_empty()
                            && !s.eq_ignore_ascii_case(".bat")
                            && !s.eq_ignore_ascii_case(".cmd")
                    })
                    .map(str::to_owned)
                    .collect()
            })
            .filter(|v: &Vec<String>| !v.is_empty())
            .unwrap_or_else(|| vec![".EXE".to_owned(), ".COM".to_owned()])
    };

    for dir in search_dirs {
        for ext in &exts {
            let candidate = if ext.is_empty() {
                dir.join(program)
            } else {
                dir.join(format!("{program}{ext}"))
            };
            if candidate.is_file() {
                return Ok(candidate.to_string_lossy().into_owned());
            }
        }
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        format!("peer launcher executable not found in trusted search path: {program}"),
    ))
}

#[cfg(windows)]
#[expect(
    clippy::too_many_lines,
    reason = "Win32 CreateProcessW with STARTUPINFOEXW handle whitelist, suspended JobObject assignment, and fail-closed cleanup"
)]
fn spawn_command_peer_windows(
    program: &str,
    launcher_args: &[String],
    remote_cmd: &str,
    extra_env: &[(String, String)],
) -> io::Result<PeerStream> {
    use std::ffi::OsString;
    use std::fs::File;
    use std::os::windows::ffi::OsStrExt as _;
    use std::os::windows::io::FromRawHandle as _;

    use windows::Win32::Foundation::{
        CloseHandle, HANDLE, HANDLE_FLAG_INHERIT, HANDLE_FLAGS, SetHandleInformation,
    };
    use windows::Win32::Security::SECURITY_ATTRIBUTES;
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    };
    use windows::Win32::System::Pipes::CreatePipe;
    use windows::Win32::System::Threading::{
        CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT,
        CreateProcessW, DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT,
        InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
        PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROCESS_INFORMATION, ResumeThread, STARTF_USESTDHANDLES,
        STARTUPINFOEXW, TerminateProcess, UpdateProcThreadAttribute,
    };
    use windows::core::{PCWSTR, PWSTR};

    /// RAII wrapper closing a raw Win32 handle unless disarmed.
    struct RawHandleGuard(HANDLE);
    impl RawHandleGuard {
        fn into_raw(self) -> HANDLE {
            let h = self.0;
            std::mem::forget(self);
            h
        }
    }
    impl Drop for RawHandleGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: `self.0` is an owned Win32 handle that was not transferred out.
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }

    struct AttrListGuard(LPPROC_THREAD_ATTRIBUTE_LIST);
    impl Drop for AttrListGuard {
        fn drop(&mut self) {
            // SAFETY: `self.0` was initialized by `InitializeProcThreadAttributeList`.
            unsafe {
                DeleteProcThreadAttributeList(self.0);
            }
        }
    }

    let (app_path, cmdline) = if is_windows_batch_script(program) {
        // Resolve ComSpec from parent process environment BEFORE applying `extra_env`.
        let comspec = std::env::var("ComSpec")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| r"C:\Windows\System32\cmd.exe".to_owned());
        let line = format_windows_batch_cmdline(&comspec, program, launcher_args, remote_cmd)?;
        (comspec, line)
    } else {
        // Resolve `program` to an absolute path WITHOUT searching untrusted process CWD so
        // `CreateProcessW` always receives an explicit `lpApplicationName` (mitigates CWD hijack).
        let resolved_exe = resolve_windows_executable_no_cwd(program)?;
        let mut all_args = launcher_args.to_vec();
        all_args.push(remote_cmd.to_owned());
        let line = format_windows_exe_cmdline(&resolved_exe, &all_args);
        (resolved_exe, line)
    };

    // Create 3 anonymous pipes with inheritable child ends and non-inheritable parent ends.
    let create_pipe_pair = |child_is_read: bool| -> io::Result<(RawHandleGuard, RawHandleGuard)> {
        let sa = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: std::ptr::null_mut(),
            bInheritHandle: true.into(),
        };
        let mut read_h = HANDLE::default();
        let mut write_h = HANDLE::default();
        // SAFETY: `sa` is initialized and both output handle pointers are valid.
        unsafe { CreatePipe(&raw mut read_h, &raw mut write_h, Some(&raw const sa), 0) }
            .map_err(io::Error::other)?;
        let read_g = RawHandleGuard(read_h);
        let write_g = RawHandleGuard(write_h);
        let parent_h = if child_is_read { write_g.0 } else { read_g.0 };
        // SAFETY: marking the parent end non-inheritable prevents it from leaking into children.
        unsafe { SetHandleInformation(parent_h, HANDLE_FLAG_INHERIT.0, HANDLE_FLAGS::default()) }
            .map_err(io::Error::other)?;
        Ok((read_g, write_g))
    };

    let (child_stdin, parent_stdin) = create_pipe_pair(true)?;
    let (parent_stdout, child_stdout) = create_pipe_pair(false)?;
    let (parent_stderr, child_stderr) = create_pipe_pair(false)?;

    // Build PROC_THREAD_ATTRIBUTE_HANDLE_LIST whitelisting strictly the 3 child pipe handles so
    // concurrent peer launches can never inherit each other's pipe handles.
    let mut handle_list: [HANDLE; 3] = [child_stdin.0, child_stdout.0, child_stderr.0];
    let mut attr_size: usize = 0;
    // SAFETY: first call queries the required byte size for a 1-attribute list.
    let _ = unsafe { InitializeProcThreadAttributeList(None, 1, None, &raw mut attr_size) };
    let mut attr_buf = vec![0u64; attr_size.div_ceil(size_of::<u64>()).max(1)];
    let attr_list = LPPROC_THREAD_ATTRIBUTE_LIST(attr_buf.as_mut_ptr().cast());
    // SAFETY: `attr_buf` has at least `attr_size` bytes and 8-byte alignment.
    unsafe { InitializeProcThreadAttributeList(Some(attr_list), 1, None, &raw mut attr_size) }
        .map_err(io::Error::other)?;

    let _attr_guard = AttrListGuard(attr_list);

    // SAFETY: `handle_list` lives until after `CreateProcessW` returns.
    unsafe {
        UpdateProcThreadAttribute(
            attr_list,
            0,
            PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
            Some(handle_list.as_mut_ptr().cast()),
            size_of_val(&handle_list),
            None,
            None,
        )
    }
    .map_err(io::Error::other)?;

    // Prepare dedicated Kill-On-Job-Close Job Object BEFORE creating the suspended process.
    // SAFETY: plain Win32 call with no pointers.
    let job_raw = unsafe { CreateJobObjectW(None, None) }.map_err(io::Error::other)?;
    let job_guard = RawHandleGuard(job_raw);
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    // SAFETY: `job_guard.0` is valid and `limits` is fully initialized.
    unsafe {
        SetInformationJobObject(
            job_guard.0,
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    }
    .map_err(io::Error::other)?;

    // Build optional UTF-16LE environment block if `extra_env` is non-empty.
    let env_wide: Option<Vec<u16>> = if extra_env.is_empty() {
        None
    } else {
        let mut merged: std::collections::BTreeMap<String, OsString> = std::env::vars_os()
            .map(|(k, v)| (k.to_string_lossy().into_owned(), v))
            .collect();
        for (k, v) in extra_env {
            // Case-insensitive overwrite for Windows env vars.
            merged.retain(|ek, _| !ek.eq_ignore_ascii_case(k));
            merged.insert(k.clone(), OsString::from(v));
        }
        let mut block = Vec::new();
        for (k, v) in merged {
            block.extend(OsString::from(k).encode_wide());
            block.push(u16::from(b'='));
            block.extend(v.encode_wide());
            block.push(0);
        }
        block.push(0);
        Some(block)
    };

    let app_wide: Vec<u16> = arke_core::wide(&app_path);
    let mut cmd_wide: Vec<u16> = arke_core::wide(&cmdline);

    let mut si = STARTUPINFOEXW::default();
    si.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
    si.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    si.StartupInfo.hStdInput = child_stdin.0;
    si.StartupInfo.hStdOutput = child_stdout.0;
    si.StartupInfo.hStdError = child_stderr.0;
    si.lpAttributeList = attr_list;

    let mut flags = CREATE_SUSPENDED
        | CREATE_NO_WINDOW
        | CREATE_NEW_PROCESS_GROUP
        | EXTENDED_STARTUPINFO_PRESENT;
    if env_wide.is_some() {
        flags |= CREATE_UNICODE_ENVIRONMENT;
    }

    let mut pi = PROCESS_INFORMATION::default();
    // SAFETY: all pointers (`app_wide`, `cmd_wide`, `env_wide`, `si`, `pi`) remain valid for the
    // duration of `CreateProcessW`; `(&raw const si).cast()` preserves full `STARTUPINFOEXW`
    // provenance for `EXTENDED_STARTUPINFO_PRESENT`; `handle_list` restricts inheritance strictly
    // to the 3 child pipe handles.
    unsafe {
        CreateProcessW(
            PCWSTR(app_wide.as_ptr()),
            Some(PWSTR(cmd_wide.as_mut_ptr())),
            None,
            None,
            true,
            flags,
            env_wide.as_ref().map(|w| w.as_ptr().cast()),
            PCWSTR::null(),
            (&raw const si).cast(),
            &raw mut pi,
        )
    }
    .map_err(io::Error::other)?;

    // Close our copies of the child pipe ends immediately so EOF propagates when the child exits.
    drop(child_stdin);
    drop(child_stdout);
    drop(child_stderr);

    let proc_guard = RawHandleGuard(pi.hProcess);
    let thread_guard = RawHandleGuard(pi.hThread);

    // Assign suspended process to Job Object BEFORE resuming (zero escaped descendants!).
    // SAFETY: `job_guard.0` and `proc_guard.0` are valid open handles.
    let assign_res = unsafe { AssignProcessToJobObject(job_guard.0, proc_guard.0) };
    if let Err(err) = assign_res {
        // SAFETY: fail closed — terminate the suspended process before releasing handles.
        unsafe {
            let _ = TerminateProcess(proc_guard.0, 1);
        }
        return Err(io::Error::other(format!(
            "AssignProcessToJobObject failed: {err}"
        )));
    }

    // SAFETY: `thread_guard.0` is the suspended primary thread of the newly assigned process.
    let prev_suspend = unsafe { ResumeThread(thread_guard.0) };
    if prev_suspend == u32::MAX {
        // SAFETY: fail closed — terminate process if resume failed.
        unsafe {
            let _ = TerminateProcess(proc_guard.0, 1);
        }
        return Err(io::Error::last_os_error());
    }
    drop(thread_guard);

    // Transfer owned parent pipe handles into standard `File`s.
    // SAFETY: each parent handle is owned exclusively and disarmed from `RawHandleGuard`.
    let stdin_file = unsafe { File::from_raw_handle(parent_stdin.into_raw().0.cast()) };
    // SAFETY: exclusive ownership transferred from `RawHandleGuard`.
    let stdout_file = unsafe { File::from_raw_handle(parent_stdout.into_raw().0.cast()) };
    // SAFETY: exclusive ownership transferred from `RawHandleGuard`.
    let stderr_file = unsafe { File::from_raw_handle(parent_stderr.into_raw().0.cast()) };

    let job_shared = Arc::new(WinJobHandle(Mutex::new(Some(
        job_guard.into_raw().0 as isize,
    ))));
    let proc_raw = proc_guard.into_raw().0 as isize;

    let stderr_tail = Arc::new(Mutex::new(String::new()));
    let stderr_bg = Arc::clone(&stderr_tail);
    if let Err(err) = std::thread::Builder::new()
        .name("peer-proc-stderr".into())
        .spawn(move || drain_stderr(stderr_file, &stderr_bg))
    {
        drop(stdin_file);
        job_shared.terminate();
        // SAFETY: close `proc_raw` on spawn failure.
        unsafe {
            let _ = CloseHandle(HANDLE(proc_raw as *mut _));
        }
        return Err(err);
    }

    let aborted = Arc::new(AtomicBool::new(false));
    let aborted_hook = Arc::clone(&aborted);
    let job_abort = Arc::clone(&job_shared);
    let abort_handle: AbortHandle = Arc::new(move || {
        if !aborted_hook.swap(true, Ordering::AcqRel) {
            job_abort.terminate();
        }
    });

    Ok(PeerStream {
        reader: Box::new(stdout_file),
        writer: Box::new(WinJobStdinGuard {
            stdin: Some(stdin_file),
            proc_handle: proc_raw,
            job: job_shared,
            aborted,
        }),
        stderr_tail: Some(stderr_tail),
        abort_handle: Some(abort_handle),
    })
}

#[cfg(windows)]
struct WinJobHandle(Mutex<Option<isize>>);

#[cfg(windows)]
impl WinJobHandle {
    fn terminate(&self) {
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::System::JobObjects::TerminateJobObject;
        let raw = *self.0.lock();
        if let Some(raw) = raw {
            // SAFETY: `raw` is a valid Job Object handle protected by mutex until Drop.
            unsafe {
                let _ = TerminateJobObject(HANDLE(raw as *mut _), 1);
            }
        }
    }
}

#[cfg(windows)]
impl Drop for WinJobHandle {
    fn drop(&mut self) {
        use windows::Win32::Foundation::{CloseHandle, HANDLE};
        let raw = self.0.lock().take();
        if let Some(raw) = raw {
            // SAFETY: last owner closing the Job Object handle (`KILL_ON_JOB_CLOSE`).
            unsafe {
                let _ = CloseHandle(HANDLE(raw as *mut _));
            }
        }
    }
}

#[cfg(windows)]
struct WinJobStdinGuard {
    stdin: Option<std::fs::File>,
    proc_handle: isize,
    job: Arc<WinJobHandle>,
    aborted: Arc<AtomicBool>,
}

#[cfg(windows)]
impl Write for WinJobStdinGuard {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.stdin
            .as_mut()
            .ok_or_else(|| io::Error::new(io::ErrorKind::BrokenPipe, "stdin closed"))?
            .write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stdin
            .as_mut()
            .ok_or_else(|| io::Error::new(io::ErrorKind::BrokenPipe, "stdin closed"))?
            .flush()
    }
}

#[cfg(windows)]
impl Drop for WinJobStdinGuard {
    fn drop(&mut self) {
        use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
        use windows::Win32::System::Threading::WaitForSingleObject;

        drop(self.stdin.take());
        let h = HANDLE(self.proc_handle as *mut _);
        let wait_ms = if self.aborted.load(Ordering::Acquire) {
            250
        } else {
            2000
        };
        // SAFETY: `h` is our owned process handle until closed below.
        let waited = unsafe { WaitForSingleObject(h, wait_ms) };
        if waited != WAIT_OBJECT_0 {
            self.job.terminate();
            // SAFETY: wait briefly for terminated process exit.
            unsafe {
                let _ = WaitForSingleObject(h, 1000);
            }
        }
        // SAFETY: closing our owned process handle.
        unsafe {
            let _ = CloseHandle(h);
        }
    }
}

fn drain_stderr(mut stderr: impl Read, tail: &Mutex<String>) {
    let mut buf = [0u8; 1024];
    loop {
        match stderr.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => append_stderr(tail, &buf[..n]),
        }
    }
}

/// Launches a child process directly (used in tests/local harnesses) and wraps its
/// `stdin`/`stdout`/`stderr` into a [`PeerStream`] with `stderr` drained on its own thread.
pub fn spawn_process_peer(mut cmd: Command) -> io::Result<PeerStream> {
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn()?;
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| io::Error::other("child stdin unavailable"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("child stdout unavailable"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| io::Error::other("child stderr unavailable"))?;

    let stderr_tail = Arc::new(Mutex::new(String::new()));
    let stderr_bg = Arc::clone(&stderr_tail);
    if let Err(err) = std::thread::Builder::new()
        .name("peer-proc-stderr".into())
        .spawn(move || drain_stderr(stderr, &stderr_bg))
    {
        drop(stdin);
        let _ = child.kill();
        let _ = child.wait();
        return Err(err);
    }

    Ok(PeerStream {
        reader: Box::new(stdout),
        writer: Box::new(ChildStdinGuard {
            stdin: Some(stdin),
            child: Some(child),
        }),
        stderr_tail: Some(stderr_tail),
        abort_handle: None,
    })
}

/// Owns a spawned child process alongside its `stdin`; dropping closes `stdin` so the remote
/// peer observes EOF and exits cleanly, then reaps the child process to avoid zombies.
struct ChildStdinGuard {
    stdin: Option<std::process::ChildStdin>,
    child: Option<Child>,
}

impl Write for ChildStdinGuard {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.stdin
            .as_mut()
            .ok_or_else(|| io::Error::new(io::ErrorKind::BrokenPipe, "stdin closed"))?
            .write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stdin
            .as_mut()
            .ok_or_else(|| io::Error::new(io::ErrorKind::BrokenPipe, "stdin closed"))?
            .flush()
    }
}

impl Drop for ChildStdinGuard {
    fn drop(&mut self) {
        drop(self.stdin.take());
        if let Some(mut child) = self.child.take() {
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                match child.try_wait() {
                    Ok(Some(_)) => break,
                    Ok(None) if Instant::now() >= deadline => {
                        let _ = child.kill();
                        let _ = child.wait();
                        break;
                    }
                    Ok(None) => std::thread::sleep(Duration::from_millis(15)),
                    Err(_) => {
                        let _ = child.wait();
                        break;
                    }
                }
            }
        }
    }
}

/// Maps an `io::Error` from `arke_peer::client` back into a structured [`RemoteError`].
pub(crate) fn map_peer_io_error(err: io::Error) -> RemoteError {
    if err
        .get_ref()
        .is_some_and(<dyn std::error::Error + Send + Sync + 'static>::is::<RemoteError>)
    {
        if let Some(inner) = err.into_inner()
            && let Ok(remote) = inner.downcast::<RemoteError>()
        {
            return *remote;
        }
        return RemoteError::Lost;
    }
    match err.kind() {
        io::ErrorKind::NotFound => RemoteError::NotFound,
        io::ErrorKind::PermissionDenied => RemoteError::Denied,
        io::ErrorKind::AlreadyExists => RemoteError::Exists,
        io::ErrorKind::Interrupted => RemoteError::Cancelled,
        io::ErrorKind::TimedOut => RemoteError::Timeout,
        io::ErrorKind::Unsupported => RemoteError::Unsupported,
        io::ErrorKind::BrokenPipe
        | io::ErrorKind::ConnectionReset
        | io::ErrorKind::ConnectionAborted
        | io::ErrorKind::NotConnected
        | io::ErrorKind::UnexpectedEof => RemoteError::Lost,
        _ => RemoteError::Server(err.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::peer_config::{RemoteShellPref, SshPeerRegistry};

    #[test]
    fn resolves_spaced_file_command_without_splitting_even_with_args() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("My Scripts (x86)");
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("spzeni.sh");
        std::fs::write(&script, b"#!/bin/sh\n").unwrap();

        let cfg = ResolvedPeerConfig {
            id: "spzeni1".into(),
            label: "spzeni1".into(),
            command: script.to_string_lossy().into_owned(),
            args: vec!["--flag".into()],
            config_dir: None,
            launch: PeerLaunchSpec::with_binary("arke-peer"),
            remote_shell: RemoteShellPref::Auto,
            start_path: "/".into(),
            connect_timeout: Duration::from_secs(30),
            preamble_max_bytes: 64 * 1024,
            keepalive_interval: None,
            keepalive_timeout: Duration::from_secs(15),
            env: Vec::new(),
            terminal: None,
        };
        let (prog, args) = resolve_command_argv(&cfg).unwrap();
        assert_eq!(prog, script.to_string_lossy());
        assert_eq!(args, vec!["--flag"]);
    }

    #[test]
    fn formats_windows_batch_cmdline_with_x86_spaces_and_rejects_metachars() {
        let cmd = format_windows_batch_cmdline(
            r"C:\Windows\System32\cmd.exe",
            r"C:\Program Files (x86)\sptmp2\ssh\win\spzeni.bat",
            &["--use-host".into()],
            "arke-peer --stdio",
        )
        .unwrap();
        assert_eq!(
            cmd,
            r#""C:\Windows\System32\cmd.exe" /d /c ""C:\Program Files (x86)\sptmp2\ssh\win\spzeni.bat" --use-host arke-peer --stdio""#
        );

        // Rejects cmd.exe injection in .bat path or forwarded args.
        assert!(
            format_windows_batch_cmdline(
                r"C:\Windows\System32\cmd.exe",
                r"C:\dir\spzeni.bat & calc",
                &[],
                "arke-peer --stdio",
            )
            .is_err()
        );
        assert!(
            format_windows_batch_cmdline(
                r"C:\Windows\System32\cmd.exe",
                r"C:\dir\spzeni.bat",
                &["arg with space".into()],
                "arke-peer --stdio",
            )
            .is_err()
        );
        assert!(
            format_windows_batch_cmdline(
                r"C:\Windows\System32\cmd.exe",
                r"C:\dir\spzeni.bat",
                &[],
                r"arke-peer --stdio & calc",
            )
            .is_err()
        );
    }

    #[test]
    fn concurrent_command_launches_isolate_handles_and_reach_eof_promptly() {
        let tmp = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        let script = {
            use std::os::unix::fs::PermissionsExt as _;
            let p = tmp.path().join("echo_stdin.sh");
            std::fs::write(
                &p,
                b"#!/bin/sh\necho READY\necho ERR_READY >&2\ncat >/dev/null\n",
            )
            .unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
            p
        };
        #[cfg(windows)]
        let script = {
            let p = tmp.path().join("echo_stdin.bat");
            std::fs::write(
                &p,
                b"@echo off\r\necho READY\r\necho ERR_READY 1>&2\r\nfindstr \"^\" >nul\r\n",
            )
            .unwrap();
            p
        };

        let json = serde_json::json!({
            "version": 1,
            "enabled": true,
            "peers": [
                {"id": "peer-a", "command": script.to_string_lossy()},
                {"id": "peer-b", "command": script.to_string_lossy()}
            ]
        });
        let reg = SshPeerRegistry::from_json_bytes(&serde_json::to_vec(&json).unwrap(), None, None);
        let cfg_a = reg.peers.get("peer-a").unwrap().clone();
        let cfg_b = reg.peers.get("peer-b").unwrap().clone();

        // Spawn both peers truly concurrently across a barrier to stress handle-inheritance
        // isolation (`PROC_THREAD_ATTRIBUTE_HANDLE_LIST` on Windows / `CLOEXEC` on Unix).
        let barrier = Arc::new(std::sync::Barrier::new(2));
        let b1 = Arc::clone(&barrier);
        let t_a = std::thread::spawn(move || {
            b1.wait();
            spawn_command_peer(&cfg_a).unwrap()
        });
        let b2 = Arc::clone(&barrier);
        let t_b = std::thread::spawn(move || {
            b2.wait();
            spawn_command_peer(&cfg_b).unwrap()
        });
        let mut stream_a = t_a.join().unwrap();
        let stream_b = t_b.join().unwrap();

        // Read initial READY line from peer A (tolerant of CRLF on Windows).
        let mut line = Vec::new();
        let mut byte = [0u8; 1];
        while line.len() < 16 {
            stream_a.reader.read_exact(&mut byte).unwrap();
            line.push(byte[0]);
            if byte[0] == b'\n' {
                break;
            }
        }
        assert_eq!(String::from_utf8_lossy(&line).trim(), "READY");

        // Close peer A's stdin while peer B remains alive: peer A must exit promptly AND its
        // parent-side stdout must reach EOF promptly without hanging on peer B!
        let t0 = Instant::now();
        drop(stream_a.writer);
        let mut rest = Vec::new();
        stream_a.reader.read_to_end(&mut rest).unwrap();
        assert!(
            t0.elapsed() < Duration::from_secs(3),
            "peer A stdout did not reach EOF promptly while peer B was alive: {:?}",
            t0.elapsed()
        );
        // Verify stderr tail captured peer A's stderr line cleanly.
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if stream_a
                .stderr_tail
                .as_ref()
                .is_some_and(|s| s.lock().contains("ERR_READY"))
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            stream_a
                .stderr_tail
                .as_ref()
                .unwrap()
                .lock()
                .contains("ERR_READY")
        );

        // Clean up peer B.
        drop(stream_b);
    }

    #[test]
    fn relative_command_never_falls_back_to_cwd_and_nonempty_args_skip_tokenization() {
        let no_dir = serde_json::json!({
            "version": 1,
            "enabled": true,
            "peers": [{"id": "rel", "command": "./missing-launcher.sh"}]
        });
        let reg =
            SshPeerRegistry::from_json_bytes(&serde_json::to_vec(&no_dir).unwrap(), None, None);
        let cfg = reg.peers.get("rel").unwrap();
        assert!(resolve_command_argv(cfg).is_err());

        let cfg_path = std::path::PathBuf::from("/trusted/dir/ssh-peers.json");
        let reg2 = SshPeerRegistry::from_json_bytes(
            &serde_json::to_vec(&no_dir).unwrap(),
            Some(cfg_path),
            None,
        );
        let (prog, args) = resolve_command_argv(reg2.peers.get("rel").unwrap()).unwrap();
        assert!(
            Path::new(&prog).starts_with("/trusted/dir"),
            "expected anchored path under /trusted/dir, got {prog}"
        );
        assert!(args.is_empty());

        #[cfg(windows)]
        let abs_spaced = r"C:\Program Files (x86)\My Tools\spzeni.bat";
        #[cfg(not(windows))]
        let abs_spaced = "/opt/My Tools/spzeni.sh";

        let with_args = serde_json::json!({
            "version": 1,
            "enabled": true,
            "peers": [{
                "id": "spaced",
                "command": abs_spaced,
                "args": ["--fast"]
            }]
        });
        let reg3 =
            SshPeerRegistry::from_json_bytes(&serde_json::to_vec(&with_args).unwrap(), None, None);
        let (prog3, args3) = resolve_command_argv(reg3.peers.get("spaced").unwrap()).unwrap();
        assert_eq!(prog3, abs_spaced);
        assert_eq!(args3, vec!["--fast"]);
    }
}
