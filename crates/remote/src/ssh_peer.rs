// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! SSH `exec` transport for headless `arke-peer` sessions (`arke-ssh://`).
//!
//! Reuses Arke's audited `russh` handshake, `KnownHosts` verification, and `SshAuth`
//! (key file, password, or SSH agent) without SFTP, listening ports, or invented crypto.
//! Protocol frames travel over the SSH `exec` channel's `stdout`/`stdin` (`ChannelMsg::Data`),
//! while `stderr` (`ChannelMsg::ExtendedData { ext: 1 }`) is captured separately for diagnostics.

use std::io::{self, Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use arke_core::remote::RemoteUrl;
use arke_peer::client::PeerStream;
use arke_peer::launch::PeerLaunchSpec;
use parking_lot::Mutex;
use russh::ChannelMsg;

use crate::error::{RemoteError, RemoteResult};
use crate::known_hosts::KnownHosts;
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
        if out.is_empty() {
            return Ok(0);
        }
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

/// Blocking `Write` adapter over a `flume` byte-chunk sender.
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

fn append_stderr(tail: &Mutex<String>, bytes: &[u8]) {
    let text = String::from_utf8_lossy(bytes);
    for line in text.lines() {
        let trimmed = line.trim();
        if !trimmed.is_empty() {
            log::debug!("ssh-peer stderr: {trimmed}");
        }
    }
    let mut guard = tail.lock();
    guard.push_str(&text);
    if guard.len() > MAX_STDERR_TAIL {
        let drop_to = guard.len() - MAX_STDERR_TAIL;
        // Advance to a valid UTF-8 char boundary.
        let boundary = (drop_to..guard.len())
            .find(|&i| guard.is_char_boundary(i))
            .unwrap_or(guard.len());
        guard.drain(..boundary);
    }
}

/// Connects via `russh`, verifies the host key, authenticates, executes `launch` on an SSH
/// session channel, and returns a [`PeerStream`] with strict `stdout`/`stderr` separation.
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
    let stderr_tail = Arc::new(Mutex::new(String::new()));
    let stderr_pump = Arc::clone(&stderr_tail);
    let origin = url.origin();

    // Pump SSH channel stdout/stderr/stdin on the existing tokio runtime. Using `pending_in` +
    // `in_tx.reserve()` guarantees outbound `Cancel`/control frames on `out_rx` are NEVER blocked
    // even when inbound stdout backpressure fills `in_tx` to capacity! Keeping `handle` alive
    // inside this task keeps the authenticated SSH transport open for the lifetime of the channel
    // and closes it cleanly when the client drops `FlumeWriter`.
    tokio::spawn(async move {
        let _handle = handle;
        let mut pending_in: Option<Vec<u8>> = None;
        loop {
            tokio::select! {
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
    })
}

/// Launches a child process (e.g. `ssh -T ... arke-peer --stdio` or local `arke-peer --stdio`)
/// and wraps its `stdin`/`stdout`/`stderr` into a [`PeerStream`] with `stderr` drained on its
/// own background thread so it can never deadlock or corrupt binary frames on `stdout`.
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
        .spawn(move || {
            let mut stderr = stderr;
            let mut buf = [0u8; 1024];
            loop {
                match stderr.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => append_stderr(&stderr_bg, &buf[..n]),
                }
            }
        })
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
            // Give the peer a brief chance to exit cleanly on stdin EOF before reaping.
            let deadline = std::time::Instant::now() + Duration::from_secs(2);
            loop {
                match child.try_wait() {
                    Ok(Some(_)) | Err(_) => break,
                    Ok(None) if std::time::Instant::now() >= deadline => {
                        let _ = child.kill();
                        let _ = child.wait();
                        break;
                    }
                    Ok(None) => std::thread::sleep(Duration::from_millis(15)),
                }
            }
        }
    }
}

/// Maps an `io::Error` from `arke_peer::client` back into a structured [`RemoteError`].
pub(crate) fn map_peer_io_error(err: io::Error) -> RemoteError {
    // If an underlying RemoteError was wrapped in `io::Error::other`, preserve it!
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
        io::ErrorKind::ReadOnlyFilesystem => RemoteError::ReadOnly,
        io::ErrorKind::Unsupported => RemoteError::Unsupported,
        io::ErrorKind::StorageFull => RemoteError::NoSpace,
        io::ErrorKind::TimedOut => RemoteError::Timeout,
        io::ErrorKind::BrokenPipe
        | io::ErrorKind::ConnectionReset
        | io::ErrorKind::ConnectionAborted
        | io::ErrorKind::UnexpectedEof => RemoteError::Lost,
        _ => RemoteError::Server(err.to_string()),
    }
}
