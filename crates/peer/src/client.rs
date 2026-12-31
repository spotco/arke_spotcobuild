// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! Multiplexed `arke-peer` client and transport-separated reconnection/resynchronization manager.
//!
//! Two distinct layers (applying Zed's remote transport lesson):
//! 1. [`PeerClient`]: owns one authenticated SSH stdio stream (`reader` + `writer` + optional
//!    `stderr` capture). Runs a dedicated reader thread and writer thread so concurrent requests
//!    across independent Arke panes never block each other, `Cancel` / `CancelGeneration` frames
//!    bypass busy read streams, and streaming directories use bounded channels with backpressure.
//! 2. [`ReconnectingPeer`]: owns the transport factory, session `epoch`, and logical watch
//!    subscriptions. On transport drop, it refuses to silently replay mutating operations; on
//!    reconnect, it establishes a fresh [`PeerClient`], re-registers every still-alive logical
//!    watch, and emits [`ChangeEvent::Rescan`] to every restored watcher so panes resynchronize
//!    cleanly without stale state.

use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime};

use arke_core::Entry;
use arke_core::dirsize::DirSize;
use arke_core::fs::{Change, ChangeCallback, ChangeEvent, DirIter, Stale};
use parking_lot::Mutex;
use sha2::{Digest as _, Sha256};

use crate::partfile::{CollisionPolicy, CommittedFile, SafePartFile};
use crate::proto::{
    ALL_CAPS, CAP_KEEPALIVE, DEFAULT_CHUNK_SIZE, DEFAULT_LIST_BATCH, DEFAULT_LIST_BATCH_MS,
    DEFAULT_SIZE_PROGRESS_MS, MIN_PROTOCOL_VERSION, PROTOCOL_VERSION, PeerOs, Request,
    RequestEnvelope, Response, ResponseEnvelope, WireChange, WireTime, WireWatchEvent, read_frame,
    read_preface_scanning, write_frame, write_preface,
};

/// Bounded outbound write queue depth on the client.
const CLIENT_OUTBOUND_CAP: usize = 64;
/// Bounded per-stream receive buffer depth (batches/chunks in flight per request).
const STREAM_CHANNEL_CAP: usize = 128;
/// Bounded watch-callback dispatch queue depth (offloaded from `peer-cli-rx` so callbacks cannot
/// deadlock the protocol reader).
const WATCH_DISPATCH_CAP: usize = 128;
/// Poll step when waiting on a cancellable RPC so cancellation responds promptly.
const CANCEL_POLL_STEP: Duration = Duration::from_millis(30);
/// Handshake preface + `HelloAck` deadline so a stalled peer cannot hang indefinitely.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);

/// Metadata negotiated with the peer during `Hello`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeerInfo {
    /// Agreed protocol version.
    pub version: u32,
    /// Agreed capability bitmask.
    pub caps: u64,
    /// Remote operating system.
    pub os: PeerOs,
    /// Peer binary version string.
    pub peer_version: String,
    /// Unique peer process session ID (changes on every reconnect).
    pub session_id: u64,
    /// Whether the remote OS defaults to case-folding names.
    pub case_folding_default: bool,
}

/// Callback invoked with live sanitized stdout preamble lines during connection (e.g. WOL notices).
pub type StatusCallback = Arc<dyn Fn(&str) + Send + Sync>;
/// Callback invoked when a [`PeerClient`] closes (transport loss, keepalive timeout, or explicit close).
pub type CloseCallback = Arc<dyn Fn(&str) + Send + Sync>;
/// Immediate transport abort handle (kills process group / Win32 Job Object or closes SSH channel)
/// so a long Wake-on-LAN handshake can be cancelled in milliseconds without waiting on timeout.
pub type AbortHandle = Arc<dyn Fn() + Send + Sync>;

/// Options controlling handshake deadline, stdout preamble scanning, keepalive, and callbacks.
#[derive(Clone)]
pub struct ConnectOptions {
    /// Deadline for receiving `ARKEP001` + `HelloAck` (default 15s for direct SSH; 330s+ for WOL).
    pub handshake_timeout: Duration,
    /// Maximum stdout preamble bytes tolerated before `ARKEP001` (`0` = strict, zero preamble).
    pub preamble_max_bytes: usize,
    /// Optional live status sink receiving sanitized stdout preamble lines.
    pub on_status: Option<StatusCallback>,
    /// Optional cooperative cancel flag polled during handshake.
    pub cancel: Option<Arc<AtomicBool>>,
    /// Optional keepalive `Ping` interval (`None` disables; active only when peer advertises `CAP_KEEPALIVE`).
    pub keepalive_interval: Option<Duration>,
    /// Time to wait for any inbound frame after sending a keepalive `Ping`.
    pub keepalive_timeout: Duration,
    /// Optional callback invoked once when the connected [`PeerClient`] closes.
    pub on_close: Option<CloseCallback>,
}

impl Default for ConnectOptions {
    fn default() -> Self {
        Self::strict_default()
    }
}

impl ConnectOptions {
    /// Strict defaults for direct `russh` connections (15s timeout, 0 preamble bytes).
    #[must_use]
    pub fn strict_default() -> Self {
        Self {
            handshake_timeout: HANDSHAKE_TIMEOUT,
            preamble_max_bytes: 0,
            on_status: None,
            cancel: None,
            keepalive_interval: None,
            keepalive_timeout: Duration::from_secs(15),
            on_close: None,
        }
    }
}

/// Pair of bidirectional byte streams representing one connected peer session.
pub struct PeerStream {
    /// Byte stream carrying peer `stdout` frames.
    pub reader: Box<dyn Read + Send>,
    /// Byte stream feeding peer `stdin` frames.
    pub writer: Box<dyn Write + Send>,
    /// Optional recent `stderr` tail provider for richer diagnostics when handshake fails.
    pub stderr_tail: Option<Arc<Mutex<String>>>,
    /// Optional immediate abort hook invoked on handshake cancel/timeout or explicit disconnect.
    pub abort_handle: Option<AbortHandle>,
}

/// Coordinated request-admission and shutdown state so `close()` and `start_request()` cannot
/// race to leave an orphaned pending waiter or transmit a queued mutation after closure.
#[derive(Default)]
struct PendingState {
    closed: bool,
    close_reason: Option<String>,
    pending: HashMap<u64, flume::Sender<ResponseEnvelope>>,
}

/// Shared state between [`PeerClient`] callers and its background reader/writer threads.
struct Shared {
    state: Mutex<PendingState>,
    watches: Mutex<HashMap<u64, (PathBuf, Arc<ChangeCallback>)>>,
    closed_fast: AtomicBool,
    on_close: Mutex<Option<CloseCallback>>,
    abort_handle: Option<AbortHandle>,
    started_at: Instant,
    last_rx_ms: AtomicU64,
}

impl Shared {
    fn note_rx(&self) {
        let elapsed = u64::try_from(self.started_at.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.last_rx_ms.store(elapsed, Ordering::Release);
    }

    fn elapsed_ms(&self) -> u64 {
        u64::try_from(self.started_at.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    fn mark_closed(&self, reason: String) {
        self.closed_fast.store(true, Ordering::Release);
        let first_close = {
            let mut guard = self.state.lock();
            let first = !guard.closed;
            if first {
                guard.closed = true;
                guard.close_reason = Some(reason.clone());
            }
            // Wake every pending request immediately by dropping all senders.
            guard.pending.clear();
            first
        };
        if first_close {
            if let Some(abort) = &self.abort_handle {
                abort();
            }
            let cb = self.on_close.lock().take();
            if let Some(cb) = cb {
                cb(&reason);
            }
        }
    }

    fn lost_error(&self) -> io::Error {
        let msg = self
            .state
            .lock()
            .close_reason
            .clone()
            .unwrap_or_else(|| "SSH peer connection closed".into());
        io::Error::new(io::ErrorKind::BrokenPipe, msg)
    }
}

/// One live, multiplexed session with a remote `arke-peer` process.
pub struct PeerClient {
    info: PeerInfo,
    out_tx: flume::Sender<RequestEnvelope>,
    shared: Arc<Shared>,
    next_req: AtomicU64,
    next_watch: AtomicU64,
}

/// Strips ANSI escape sequences, control characters, and credential-like tokens from peer
/// stderr diagnostics before surfacing them in handshake errors.
fn sanitize_diagnostic(raw: &str) -> String {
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
        if ch == '\t' || !ch.is_control() {
            cleaned.push(ch);
        } else {
            cleaned.push(' ');
        }
    }
    let mut out = String::new();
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
        if out.len() >= 240 {
            out.truncate(240);
            out.push_str("...");
            break;
        }
    }
    out
}

impl PeerClient {
    /// Performs the strict stream preface and `Hello` / `HelloAck` handshake within
    /// [`HANDSHAKE_TIMEOUT`], validates protocol version and capability intersection, and starts
    /// the background reader, writer, and watch-dispatch threads.
    pub fn connect(stream: PeerStream) -> io::Result<Arc<Self>> {
        Self::connect_with_options(stream, ConnectOptions::strict_default())
    }

    /// Performs the stream preface (with optional bounded stdout preamble scanning for WOL/wrapper
    /// notices) and `Hello` / `HelloAck` handshake using `opts`, then starts the background
    /// reader, writer (with optional non-starving keepalive), and watch-dispatch threads.
    #[expect(
        clippy::too_many_lines,
        reason = "handshake with preamble/cancel/timeout plus spawning paired reader, writer/keepalive, and watch-dispatch threads"
    )]
    pub fn connect_with_options(stream: PeerStream, opts: ConnectOptions) -> io::Result<Arc<Self>> {
        let PeerStream {
            reader,
            writer,
            stderr_tail,
            abort_handle,
        } = stream;
        let stderr_note = |base: io::Error| -> io::Error {
            if let Some(buf) = &stderr_tail {
                let raw = buf.lock().trim().to_owned();
                let text = sanitize_diagnostic(&raw);
                if !text.is_empty() {
                    return io::Error::new(base.kind(), format!("{base} (peer stderr: {text})"));
                }
            }
            base
        };
        let abort_now = || {
            if let Some(abort) = &abort_handle {
                abort();
            }
        };

        let hello = RequestEnvelope {
            req_id: 1,
            nav_gen: 0,
            body: Request::Hello {
                min_version: MIN_PROTOCOL_VERSION,
                max_version: PROTOCOL_VERSION,
                caps: ALL_CAPS,
                client_version: env!("CARGO_PKG_VERSION").to_owned(),
            },
        };

        let (hs_tx, hs_rx) = flume::bounded::<
            io::Result<(Box<dyn Read + Send>, Box<dyn Write + Send>, PeerInfo)>,
        >(1);
        let preamble_max = opts.preamble_max_bytes;
        let on_status = opts.on_status.clone();
        std::thread::Builder::new()
            .name("peer-handshake".into())
            .spawn(move || {
                let mut reader = reader;
                let mut writer = writer;
                let res = (|| -> io::Result<PeerInfo> {
                    // Wait for the server's `ARKEP001` preface FIRST (scanning past any WOL or
                    // wrapper stdout notices) BEFORE writing the client preface + `Hello` to
                    // stdin. That guarantees pre-SSH readiness probes (such as
                    // `sptmp2_network_computers` `probe_host` inheriting stdin) can never consume
                    // client handshake bytes before the real `arke-peer` process owns the channel.
                    if let Some(cb) = on_status {
                        let mut forward = |line: &str| cb(line);
                        let _ =
                            read_preface_scanning(&mut reader, preamble_max, Some(&mut forward))?;
                    } else {
                        let _ = read_preface_scanning(&mut reader, preamble_max, None)?;
                    }
                    write_preface(&mut writer)?;
                    write_frame(&mut writer, &hello.encode())?;
                    let ack_bytes = read_frame(&mut reader)?;
                    let ack = ResponseEnvelope::decode(&ack_bytes).ok_or_else(|| {
                        io::Error::new(io::ErrorKind::InvalidData, "malformed HelloAck")
                    })?;
                    match ack.body {
                        Response::HelloAck {
                            version,
                            caps,
                            os,
                            peer_version,
                            session_id,
                            case_folding_default,
                        } => {
                            if !(MIN_PROTOCOL_VERSION..=PROTOCOL_VERSION).contains(&version) {
                                return Err(io::Error::new(
                                    io::ErrorKind::Unsupported,
                                    format!(
                                        "peer negotiated unsupported protocol version {version}"
                                    ),
                                ));
                            }
                            Ok(PeerInfo {
                                version,
                                caps: caps & ALL_CAPS,
                                os,
                                peer_version,
                                session_id,
                                case_folding_default,
                            })
                        }
                        Response::Error { kind, message } => {
                            Err(io::Error::new(kind.to_io_kind(), message))
                        }
                        other => Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            format!("unexpected response to Hello: {other:?}"),
                        )),
                    }
                })();
                let _ = hs_tx.send(res.map(|info| (reader, writer, info)));
            })?;

        let deadline = Instant::now() + opts.handshake_timeout;
        let (reader, writer, info) = loop {
            if opts
                .cancel
                .as_ref()
                .is_some_and(|c| c.load(Ordering::Acquire))
            {
                abort_now();
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "peer connection cancelled",
                ));
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                abort_now();
                return Err(stderr_note(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "timed out waiting for peer handshake",
                )));
            }
            let wait = remaining.min(Duration::from_millis(50));
            match hs_rx.recv_timeout(wait) {
                Ok(Ok(triple)) => break triple,
                Ok(Err(err)) => {
                    abort_now();
                    if opts
                        .cancel
                        .as_ref()
                        .is_some_and(|c| c.load(Ordering::Acquire))
                    {
                        return Err(io::Error::new(
                            io::ErrorKind::Interrupted,
                            "peer connection cancelled",
                        ));
                    }
                    return Err(stderr_note(err));
                }
                Err(flume::RecvTimeoutError::Timeout) => {}
                Err(flume::RecvTimeoutError::Disconnected) => {
                    abort_now();
                    return Err(stderr_note(io::Error::new(
                        io::ErrorKind::BrokenPipe,
                        "handshake thread stopped unexpectedly",
                    )));
                }
            }
        };

        let shared = Arc::new(Shared {
            state: Mutex::default(),
            watches: Mutex::default(),
            closed_fast: AtomicBool::new(false),
            on_close: Mutex::new(opts.on_close),
            abort_handle,
            started_at: Instant::now(),
            last_rx_ms: AtomicU64::new(0),
        });
        shared.note_rx();
        let (out_tx, out_rx) = flume::bounded::<RequestEnvelope>(CLIENT_OUTBOUND_CAP);
        let (watch_tx, watch_rx) =
            flume::bounded::<(Arc<ChangeCallback>, ChangeEvent)>(WATCH_DISPATCH_CAP);
        // Sticky Rescan overflow map: if `watch_tx` is momentarily full, record the affected
        // watcher here so the callback thread guarantees a `ChangeEvent::Rescan` once caught up.
        let pending_rescans: Arc<Mutex<HashMap<u64, Arc<ChangeCallback>>>> = Arc::default();
        let dispatch_rescans = Arc::clone(&pending_rescans);

        let sid = info.session_id;
        // Dedicated watch callback dispatch thread so callbacks can never deadlock `peer-cli-rx`.
        std::thread::Builder::new()
            .name(format!("peer-watch-cb-{sid}"))
            .spawn(move || {
                while let Ok((cb, event)) = watch_rx.recv() {
                    cb(event);
                    let overflow: Vec<Arc<ChangeCallback>> = {
                        let mut guard = dispatch_rescans.lock();
                        if guard.is_empty() {
                            Vec::new()
                        } else {
                            guard.drain().map(|(_, c)| c).collect()
                        }
                    };
                    for overflow_cb in overflow {
                        overflow_cb(ChangeEvent::Rescan);
                    }
                }
            })?;

        let keepalive_interval = if (info.caps & CAP_KEEPALIVE) != 0 {
            opts.keepalive_interval
        } else {
            None
        };
        let keepalive_timeout = opts.keepalive_timeout.max(Duration::from_secs(1));
        let writer_shared = Arc::clone(&shared);
        std::thread::Builder::new()
            .name(format!("peer-cli-tx-{sid}"))
            .spawn(move || {
                let mut writer = writer;
                let mut next_keepalive = keepalive_interval.map(|d| Instant::now() + d);
                let mut awaiting_pong_since: Option<(Instant, u64)> = None;
                let mut ping_seq: u64 = 1;

                loop {
                    if writer_shared.closed_fast.load(Ordering::Acquire) {
                        break;
                    }
                    // Check monotonic keepalive deadlines independently of outbound write rate so
                    // continuous outbound traffic can never starve liveness detection.
                    if let Some(interval) = keepalive_interval {
                        let now = Instant::now();
                        let last_rx = writer_shared.last_rx_ms.load(Ordering::Acquire);
                        if let Some((sent_at, rx_at_send)) = awaiting_pong_since {
                            if last_rx > rx_at_send {
                                awaiting_pong_since = None;
                                next_keepalive = Some(now + interval);
                            } else if now.saturating_duration_since(sent_at) >= keepalive_timeout {
                                writer_shared.mark_closed("peer keepalive timeout".into());
                                break;
                            }
                        } else if next_keepalive.is_some_and(|due| now >= due) {
                            let idle_ms = writer_shared.elapsed_ms().saturating_sub(last_rx);
                            if idle_ms >= u64::try_from(interval.as_millis()).unwrap_or(u64::MAX) {
                                let ping = RequestEnvelope {
                                    req_id: 0,
                                    nav_gen: 0,
                                    body: Request::Ping { seq: ping_seq },
                                };
                                ping_seq = ping_seq.wrapping_add(1);
                                if let Err(err) = write_frame(&mut writer, &ping.encode()) {
                                    writer_shared.mark_closed(format!("peer write failed: {err}"));
                                    break;
                                }
                                awaiting_pong_since = Some((now, last_rx));
                            } else {
                                next_keepalive = Some(now + interval);
                            }
                        }
                    }

                    let wait_dur = match (awaiting_pong_since, next_keepalive) {
                        (Some((sent_at, _)), _) => Some(
                            (sent_at + keepalive_timeout)
                                .saturating_duration_since(Instant::now())
                                .min(Duration::from_millis(250)),
                        ),
                        (None, Some(due)) => Some(
                            due.saturating_duration_since(Instant::now())
                                .min(Duration::from_secs(1)),
                        ),
                        (None, None) => None,
                    };

                    let recv_res = match wait_dur {
                        Some(d) => out_rx.recv_timeout(d),
                        None => out_rx.recv().map_err(|flume::RecvError::Disconnected| {
                            flume::RecvTimeoutError::Disconnected
                        }),
                    };

                    match recv_res {
                        Ok(env) => {
                            // Never transmit queued requests/mutations after local closure!
                            if writer_shared.closed_fast.load(Ordering::Acquire) {
                                break;
                            }
                            if let Err(err) = write_frame(&mut writer, &env.encode()) {
                                writer_shared.mark_closed(format!("peer write failed: {err}"));
                                break;
                            }
                        }
                        Err(flume::RecvTimeoutError::Timeout) => {}
                        Err(flume::RecvTimeoutError::Disconnected) => break,
                    }
                }
            })?;

        let reader_shared = Arc::clone(&shared);
        let reader_out_tx = out_tx.clone();
        std::thread::Builder::new()
            .name(format!("peer-cli-rx-{sid}"))
            .spawn(move || {
                let mut reader = reader;
                loop {
                    let frame = match read_frame(&mut reader) {
                        Ok(f) => f,
                        Err(err) => {
                            reader_shared.mark_closed(format!("peer read failed: {err}"));
                            break;
                        }
                    };
                    if reader_shared.closed_fast.load(Ordering::Acquire) {
                        break;
                    }
                    reader_shared.note_rx();
                    let Some(env) = ResponseEnvelope::decode(&frame) else {
                        reader_shared.mark_closed("malformed frame from peer".into());
                        break;
                    };
                    if let Response::WatchEvent { watch_id, event } = env.body {
                        let target = {
                            let guard = reader_shared.watches.lock();
                            guard
                                .get(&watch_id)
                                .map(|(base_dir, cb)| (base_dir.clone(), Arc::clone(cb)))
                        };
                        if let Some((base_dir, cb)) = target {
                            let mapped = wire_watch_to_change_event(&base_dir, event);
                            if watch_tx.try_send((Arc::clone(&cb), mapped)).is_err() {
                                pending_rescans.lock().insert(watch_id, cb);
                            }
                        }
                        continue;
                    }
                    let req_id = env.req_id;
                    let terminal = is_terminal_response(&env.body);
                    let tx = {
                        let mut st = reader_shared.state.lock();
                        if terminal {
                            st.pending.remove(&req_id)
                        } else {
                            st.pending.get(&req_id).cloned()
                        }
                    };
                    if let Some(tx) = tx {
                        // Never block the sole multiplexed reader on a stalled/paused consumer:
                        // if a stream's 128-frame buffer fills up, cancel only THAT stream so
                        // unrelated panes, pings, and watches continue unblocked!
                        match tx.try_send(env) {
                            Ok(()) => {}
                            Err(flume::TrySendError::Full(_)) => {
                                log::warn!(
                                    "peer stream req_id={req_id} consumer stalled; cancelling stream to protect multiplexing"
                                );
                                reader_shared.state.lock().pending.remove(&req_id);
                                let _ = reader_out_tx.try_send(RequestEnvelope {
                                    req_id: 0,
                                    nav_gen: 0,
                                    body: Request::Cancel {
                                        target_req_id: req_id,
                                    },
                                });
                            }
                            Err(flume::TrySendError::Disconnected(_)) => {
                                reader_shared.state.lock().pending.remove(&req_id);
                            }
                        }
                    }
                }
            })?;

        Ok(Arc::new(Self {
            info,
            out_tx,
            shared,
            next_req: AtomicU64::new(2),
            next_watch: AtomicU64::new(1),
        }))
    }

    /// Negotiated peer session info.
    pub fn info(&self) -> &PeerInfo {
        &self.info
    }

    /// Whether the underlying transport has disconnected.
    pub fn is_closed(&self) -> bool {
        self.shared.closed_fast.load(Ordering::Acquire)
    }

    /// Distinguishes an actual transport loss (`BrokenPipe`, eligible for reconnect) from a
    /// per-stream backpressure cancellation on an otherwise healthy connection (`Interrupted`).
    fn stream_disconnected_error(&self) -> io::Error {
        if self.is_closed() {
            self.shared.lost_error()
        } else {
            io::Error::new(
                io::ErrorKind::Interrupted,
                "remote stream stalled and cancelled",
            )
        }
    }

    /// Forces local teardown of the client (dropping pending waiters and waking the writer so
    /// queued frames are discarded without transmission).
    pub fn close(&self, reason: &str) {
        self.shared.mark_closed(reason.to_owned());
        // Wake `out_rx.recv()` if idle so the writer thread sees `closed_fast` and drops `writer`.
        let _ = self.out_tx.try_send(RequestEnvelope {
            req_id: 0,
            nav_gen: 0,
            body: Request::Cancel { target_req_id: 0 },
        });
    }

    fn alloc_req(&self) -> u64 {
        self.next_req.fetch_add(1, Ordering::Relaxed)
    }

    fn try_send_one_way(&self, nav_gen: u64, body: Request) {
        if self.is_closed() {
            return;
        }
        let env = RequestEnvelope {
            req_id: 0,
            nav_gen,
            body,
        };
        let _ = self.out_tx.try_send(env);
    }

    fn start_request(
        &self,
        nav_gen: u64,
        body: Request,
        cap: usize,
    ) -> io::Result<(u64, flume::Receiver<ResponseEnvelope>)> {
        let req_id = self.alloc_req();
        let (tx, rx) = flume::bounded(cap);
        // Atomically check `closed` and register `pending` under one lock so `close()` can never
        // clear `pending` between the check and insertion.
        {
            let mut st = self.shared.state.lock();
            if st.closed {
                return Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    st.close_reason
                        .clone()
                        .unwrap_or_else(|| "SSH peer connection closed".into()),
                ));
            }
            st.pending.insert(req_id, tx);
        }
        let env = RequestEnvelope {
            req_id,
            nav_gen,
            body,
        };
        if self.out_tx.send(env).is_err() {
            self.shared.state.lock().pending.remove(&req_id);
            return Err(self.shared.lost_error());
        }
        Ok((req_id, rx))
    }

    fn call_single(&self, nav_gen: u64, body: Request) -> io::Result<Response> {
        let (req_id, rx) = self.start_request(nav_gen, body, 2)?;
        let resp = rx.recv().map_err(|_disconnected| {
            self.shared.state.lock().pending.remove(&req_id);
            self.shared.lost_error()
        })?;
        Ok(resp.body)
    }

    /// Sends a non-blocking cancel for a specific in-flight request ID.
    pub fn cancel_request(&self, target_req_id: u64) {
        self.try_send_one_way(0, Request::Cancel { target_req_id });
    }

    /// Propagates an Arke navigation generation cancellation across SSH without ever blocking
    /// the caller (safe to invoke from the UI thread; drops only if the outbound buffer is full).
    pub fn cancel_generation(&self, target_nav_gen: u64) {
        if target_nav_gen == 0 {
            return;
        }
        self.try_send_one_way(target_nav_gen, Request::CancelGeneration { target_nav_gen });
    }

    /// Sends a `Ping` and waits for `Pong`.
    pub fn ping(&self, seq: u64) -> io::Result<u64> {
        match self.call_single(0, Request::Ping { seq })? {
            Response::Pong { seq } => Ok(seq),
            Response::Error { kind, message } => Err(io::Error::new(kind.to_io_kind(), message)),
            other => Err(unexpected_resp(other)),
        }
    }

    /// Stats one remote path.
    pub fn stat(&self, remote_path: &str) -> io::Result<Entry> {
        match self.call_single(
            0,
            Request::Stat {
                path: remote_path.to_owned(),
            },
        )? {
            Response::StatResult(entry) => Ok(entry.into_entry()),
            Response::Error { kind, message } => Err(io::Error::new(kind.to_io_kind(), message)),
            other => Err(unexpected_resp(other)),
        }
    }

    /// Streams a remote directory in bounded batches as an [`arke_core::fs::DirIter`].
    ///
    /// As soon as `stale()` returns `true` (or the iterator is dropped early), sends
    /// [`Request::Cancel`] over SSH so the peer aborts reading immediately.
    pub fn list_dir_stream(
        self: &Arc<Self>,
        remote_path: &str,
        nav_gen: u64,
        stale: Option<Stale>,
    ) -> io::Result<DirIter> {
        let (req_id, rx) = self.start_request(
            nav_gen,
            Request::ListDir {
                path: remote_path.to_owned(),
                batch_size: DEFAULT_LIST_BATCH,
                max_batch_ms: DEFAULT_LIST_BATCH_MS,
            },
            STREAM_CHANNEL_CAP,
        )?;
        // Peek the first frame so immediate errors (NotFound, Denied, Lost) surface from
        // `read_dir` / `read_dir_until` rather than silently producing an empty listing!
        let mut iter = PeerDirIter {
            client: Arc::clone(self),
            req_id,
            rx,
            stale,
            buffer: std::collections::VecDeque::new(),
            done: false,
            cancelled: false,
        };
        if let Some(first_err) = iter.prime_first_batch() {
            return Err(first_err);
        }
        Ok(Box::new(iter))
    }

    /// Executes a server-side recursive folder-size walk on the peer, streaming incremental
    /// byte totals to `on_progress` and cancelling immediately across SSH if `cancel` flips.
    pub fn scan_dir_size(
        &self,
        remote_path: &str,
        nav_gen: u64,
        cancel: &AtomicBool,
        on_progress: Option<&dyn Fn(u64)>,
    ) -> io::Result<DirSize> {
        if cancel.load(Ordering::Acquire) {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
        }
        let (req_id, rx) = self.start_request(
            nav_gen,
            Request::ScanDirSize {
                path: remote_path.to_owned(),
                progress_interval_ms: DEFAULT_SIZE_PROGRESS_MS,
                seed_depth: 0,
            },
            STREAM_CHANNEL_CAP,
        )?;

        loop {
            if cancel.load(Ordering::Acquire) {
                self.cancel_request(req_id);
                self.shared.state.lock().pending.remove(&req_id);
                return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
            }
            match rx.recv_timeout(CANCEL_POLL_STEP) {
                Ok(env) => match env.body {
                    Response::DirSizeProgress { bytes, .. } => {
                        if let Some(cb) = on_progress {
                            cb(bytes);
                        }
                    }
                    Response::DirSizeSub { .. } => {}
                    Response::DirSizeDone {
                        bytes,
                        files,
                        partial,
                    } => {
                        return Ok(DirSize {
                            bytes,
                            files,
                            partial,
                        });
                    }
                    Response::Cancelled => {
                        return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
                    }
                    Response::Error { kind, message } => {
                        return Err(io::Error::new(kind.to_io_kind(), message));
                    }
                    other => return Err(unexpected_resp(other)),
                },
                Err(flume::RecvTimeoutError::Timeout) => {}
                Err(flume::RecvTimeoutError::Disconnected) => {
                    return Err(self.stream_disconnected_error());
                }
            }
        }
    }

    /// Registers a session-scoped watch on `remote_path` (`local_url_dir` is the Arke URL path
    /// prefix used to synthesize `Change` paths for `DirService`).
    pub fn watch(
        self: &Arc<Self>,
        remote_path: &str,
        local_url_dir: PathBuf,
        on_change: ChangeCallback,
    ) -> io::Result<PeerWatchGuard> {
        let watch_id = self.next_watch.fetch_add(1, Ordering::Relaxed);
        self.shared
            .watches
            .lock()
            .insert(watch_id, (local_url_dir, Arc::new(on_change)));
        match self.call_single(
            0,
            Request::Watch {
                watch_id,
                path: remote_path.to_owned(),
            },
        ) {
            Ok(Response::WatchAck { .. }) => Ok(PeerWatchGuard {
                client: Arc::clone(self),
                watch_id,
            }),
            Ok(Response::Error { kind, message }) => {
                self.shared.watches.lock().remove(&watch_id);
                Err(io::Error::new(kind.to_io_kind(), message))
            }
            Ok(other) => {
                self.shared.watches.lock().remove(&watch_id);
                Err(unexpected_resp(other))
            }
            Err(err) => {
                self.shared.watches.lock().remove(&watch_id);
                Err(err)
            }
        }
    }

    /// Reads up to `len` bytes from the beginning of a remote file.
    pub fn read_head(&self, remote_path: &str, len: u64) -> io::Result<Vec<u8>> {
        match self.call_single(
            0,
            Request::ReadHead {
                path: remote_path.to_owned(),
                len,
            },
        )? {
            Response::Bytes(bytes) => Ok(bytes),
            Response::Error { kind, message } => Err(io::Error::new(kind.to_io_kind(), message)),
            other => Err(unexpected_resp(other)),
        }
    }

    /// Streams a remote file into `out`, returning `(total_bytes, sha256)`.
    pub fn read_file_to(
        &self,
        remote_path: &str,
        max_len: u64,
        out: &mut dyn Write,
        cancel: &dyn Fn() -> bool,
        on_bytes: &mut dyn FnMut(u64),
    ) -> io::Result<(u64, [u8; 32])> {
        let (req_id, rx) = self.start_request(
            0,
            Request::ReadFile {
                path: remote_path.to_owned(),
                max_len,
                chunk_size: DEFAULT_CHUNK_SIZE,
            },
            STREAM_CHANNEL_CAP,
        )?;
        let mut expected_offset: u64 = 0;
        let mut hasher = Sha256::new();

        loop {
            if cancel() {
                self.cancel_request(req_id);
                self.shared.state.lock().pending.remove(&req_id);
                return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
            }
            match rx.recv_timeout(CANCEL_POLL_STEP) {
                Ok(env) => match env.body {
                    Response::FileChunk { offset, data } => {
                        if offset != expected_offset {
                            self.cancel_request(req_id);
                            self.shared.state.lock().pending.remove(&req_id);
                            return Err(io::Error::new(
                                io::ErrorKind::InvalidData,
                                format!(
                                    "out-of-order chunk offset: expected {expected_offset}, got {offset}"
                                ),
                            ));
                        }
                        if let Err(err) = out.write_all(&data) {
                            self.cancel_request(req_id);
                            self.shared.state.lock().pending.remove(&req_id);
                            return Err(err);
                        }
                        hasher.update(&data);
                        expected_offset = expected_offset.saturating_add(data.len() as u64);
                        on_bytes(data.len() as u64);
                    }
                    Response::FileDone {
                        total_bytes,
                        sha256,
                    } => {
                        let actual: [u8; 32] = hasher.finalize().into();
                        if total_bytes != expected_offset || actual != sha256 {
                            return Err(io::Error::new(
                                io::ErrorKind::InvalidData,
                                "download SHA-256 or byte count mismatch",
                            ));
                        }
                        return Ok((total_bytes, sha256));
                    }
                    Response::Cancelled => {
                        return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
                    }
                    Response::Error { kind, message } => {
                        return Err(io::Error::new(kind.to_io_kind(), message));
                    }
                    other => return Err(unexpected_resp(other)),
                },
                Err(flume::RecvTimeoutError::Timeout) => {}
                Err(flume::RecvTimeoutError::Disconnected) => {
                    return Err(self.stream_disconnected_error());
                }
            }
        }
    }

    /// Downloads a remote file safely through [`SafePartFile`] (sibling `.arke-part-*`,
    /// `sync_all`, SHA-256 verification, atomic placement, automatic cleanup on cancel/error).
    pub fn download_file_safe(
        &self,
        remote_path: &str,
        local_dest: &Path,
        policy: CollisionPolicy,
        modified: Option<SystemTime>,
        cancel: &dyn Fn() -> bool,
        on_bytes: &mut dyn FnMut(u64),
    ) -> io::Result<CommittedFile> {
        let mut staged = SafePartFile::create(local_dest.to_path_buf(), policy, None)?;
        let (req_id, rx) = self.start_request(
            0,
            Request::ReadFile {
                path: remote_path.to_owned(),
                max_len: u64::MAX,
                chunk_size: DEFAULT_CHUNK_SIZE,
            },
            STREAM_CHANNEL_CAP,
        )?;
        loop {
            if cancel() {
                self.cancel_request(req_id);
                self.shared.state.lock().pending.remove(&req_id);
                staged.abort();
                return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
            }
            match rx.recv_timeout(CANCEL_POLL_STEP) {
                Ok(env) => match env.body {
                    Response::FileChunk { offset, data } => {
                        if let Err(err) = staged.write_chunk(offset, &data) {
                            self.cancel_request(req_id);
                            self.shared.state.lock().pending.remove(&req_id);
                            staged.abort();
                            return Err(err);
                        }
                        on_bytes(data.len() as u64);
                    }
                    Response::FileDone {
                        total_bytes,
                        sha256,
                    } => {
                        if staged.written() != total_bytes {
                            staged.abort();
                            return Err(io::Error::new(
                                io::ErrorKind::UnexpectedEof,
                                "download byte count mismatch",
                            ));
                        }
                        return staged.commit(Some(sha256), modified);
                    }
                    Response::Cancelled => {
                        staged.abort();
                        return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
                    }
                    Response::Error { kind, message } => {
                        staged.abort();
                        return Err(io::Error::new(kind.to_io_kind(), message));
                    }
                    other => {
                        staged.abort();
                        return Err(unexpected_resp(other));
                    }
                },
                Err(flume::RecvTimeoutError::Timeout) => {}
                Err(flume::RecvTimeoutError::Disconnected) => {
                    staged.abort();
                    return Err(self.stream_disconnected_error());
                }
            }
        }
    }

    /// Uploads a stream safely to the peer via sibling `.arke-part-*` staging, SHA-256
    /// verification, `sync_all`, and atomic placement. Never silently replayed on disconnect.
    pub fn upload_file_safe(
        &self,
        remote_path: &str,
        reader: &mut dyn Read,
        expected_size: Option<u64>,
        overwrite: bool,
        modified: Option<SystemTime>,
        cancel: &dyn Fn() -> bool,
        on_bytes: &mut dyn FnMut(u64),
    ) -> io::Result<(u64, [u8; 32])> {
        let upload_id = match self.call_single(
            0,
            Request::WriteFileBegin {
                path: remote_path.to_owned(),
                overwrite,
                expected_size,
            },
        )? {
            Response::WriteFileReady { upload_id } => upload_id,
            Response::Error { kind, message } => {
                return Err(io::Error::new(kind.to_io_kind(), message));
            }
            other => return Err(unexpected_resp(other)),
        };

        let mut buf = vec![0u8; DEFAULT_CHUNK_SIZE as usize];
        let mut offset: u64 = 0;
        let mut hasher = Sha256::new();

        loop {
            if cancel() {
                let _ = self.call_single(0, Request::WriteFileAbort { upload_id });
                return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
            }
            let n = match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => {
                    let _ = self.call_single(0, Request::WriteFileAbort { upload_id });
                    return Err(err);
                }
            };
            hasher.update(&buf[..n]);
            match self.call_single(
                0,
                Request::WriteFileChunk {
                    upload_id,
                    offset,
                    data: buf[..n].to_vec(),
                },
            ) {
                Ok(Response::WriteFileAck {
                    upload_id: ack_id,
                    written,
                }) => {
                    let expected_written = offset.saturating_add(n as u64);
                    if ack_id != upload_id || written != expected_written {
                        let _ = self.call_single(0, Request::WriteFileAbort { upload_id });
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            format!(
                                "upload ack mismatch: id={ack_id} (expected {upload_id}), written={written} (expected {expected_written})"
                            ),
                        ));
                    }
                    offset = expected_written;
                    on_bytes(n as u64);
                }
                Ok(Response::Error { kind, message }) => {
                    return Err(io::Error::new(kind.to_io_kind(), message));
                }
                Ok(other) => return Err(unexpected_resp(other)),
                Err(err) => return Err(err),
            }
        }

        let sha256: [u8; 32] = hasher.finalize().into();
        match self.call_single(
            0,
            Request::WriteFileCommit {
                upload_id,
                expected_sha256: sha256,
                modified: modified.map(WireTime::from_system_time),
            },
        )? {
            Response::WriteFileCommitted {
                bytes,
                sha256: peer_sha,
            } => {
                if bytes != offset || peer_sha != sha256 {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "upload commit verification mismatch",
                    ));
                }
                Ok((bytes, peer_sha))
            }
            Response::Error { kind, message } => Err(io::Error::new(kind.to_io_kind(), message)),
            other => Err(unexpected_resp(other)),
        }
    }

    /// Creates a directory on the peer.
    pub fn mkdir(&self, remote_path: &str) -> io::Result<()> {
        expect_ok(self.call_single(
            0,
            Request::Mkdir {
                path: remote_path.to_owned(),
            },
        )?)
    }

    /// Renames or moves an item on the peer.
    pub fn rename(&self, from: &str, to: &str, overwrite: bool) -> io::Result<()> {
        expect_ok(self.call_single(
            0,
            Request::Rename {
                from: from.to_owned(),
                to: to.to_owned(),
                overwrite,
            },
        )?)
    }

    /// Permanently deletes a file or directory on the peer.
    pub fn delete(&self, remote_path: &str, recursive: bool) -> io::Result<()> {
        self.delete_cancellable(remote_path, recursive, &|| false)
    }

    /// Permanently deletes a file or directory on the peer with cooperative cancellation.
    pub fn delete_cancellable(
        &self,
        remote_path: &str,
        recursive: bool,
        cancel: &dyn Fn() -> bool,
    ) -> io::Result<()> {
        let (req_id, rx) = self.start_request(
            0,
            Request::Delete {
                path: remote_path.to_owned(),
                recursive,
            },
            1,
        )?;
        loop {
            if cancel() {
                self.cancel_request(req_id);
                self.shared.state.lock().pending.remove(&req_id);
                return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
            }
            match rx.recv_timeout(CANCEL_POLL_STEP) {
                Ok(env) => match env.body {
                    Response::Ok => return Ok(()),
                    Response::Cancelled => {
                        return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
                    }
                    Response::Error { kind, message } => {
                        return Err(io::Error::new(kind.to_io_kind(), message));
                    }
                    other => return Err(unexpected_resp(other)),
                },
                Err(flume::RecvTimeoutError::Timeout) => {}
                Err(flume::RecvTimeoutError::Disconnected) => {
                    return Err(self.stream_disconnected_error());
                }
            }
        }
    }

    /// Updates modified timestamp on the peer.
    pub fn set_modified(&self, remote_path: &str, modified: SystemTime) -> io::Result<()> {
        expect_ok(self.call_single(
            0,
            Request::SetModified {
                path: remote_path.to_owned(),
                modified: WireTime::from_system_time(modified),
            },
        )?)
    }
}

/// RAII handle for one active watch on a [`PeerClient`]. Dropping it sends `Unwatch`.
pub struct PeerWatchGuard {
    client: Arc<PeerClient>,
    watch_id: u64,
}

impl Drop for PeerWatchGuard {
    fn drop(&mut self) {
        self.client.shared.watches.lock().remove(&self.watch_id);
        // Non-blocking: `Drop` can execute on Arke's global `watch-batch` thread and must never
        // stall other watches when the peer's outbound buffer is full.
        self.client.try_send_one_way(
            0,
            Request::Unwatch {
                watch_id: self.watch_id,
            },
        );
    }
}

/// Streaming directory iterator backed by a bounded `ListBatch` channel.
struct PeerDirIter {
    client: Arc<PeerClient>,
    req_id: u64,
    rx: flume::Receiver<ResponseEnvelope>,
    stale: Option<Stale>,
    buffer: std::collections::VecDeque<Entry>,
    done: bool,
    cancelled: bool,
}

impl PeerDirIter {
    /// Pulls the first response frame so immediate errors (`NotFound`, `Denied`, `Lost`) are
    /// returned synchronously from `read_dir` / `read_dir_until`.
    fn prime_first_batch(&mut self) -> Option<io::Error> {
        self.pull_next_batch()
    }

    fn pull_next_batch(&mut self) -> Option<io::Error> {
        while !self.done && self.buffer.is_empty() {
            if self.stale.as_ref().is_some_and(|s| s()) {
                self.cancel_now();
                return None;
            }
            match self.rx.recv_timeout(CANCEL_POLL_STEP) {
                Ok(env) => match env.body {
                    Response::ListBatch { entries, .. } => {
                        for e in entries {
                            self.buffer.push_back(e.into_entry());
                        }
                        if !self.buffer.is_empty() {
                            return None;
                        }
                    }
                    Response::ListDone { .. } | Response::Cancelled => {
                        self.done = true;
                        return None;
                    }
                    Response::Error { kind, message } => {
                        self.done = true;
                        return Some(io::Error::new(kind.to_io_kind(), message));
                    }
                    other => {
                        self.done = true;
                        return Some(unexpected_resp(other));
                    }
                },
                Err(flume::RecvTimeoutError::Timeout) => {}
                Err(flume::RecvTimeoutError::Disconnected) => {
                    self.done = true;
                    return Some(self.client.stream_disconnected_error());
                }
            }
        }
        None
    }

    fn cancel_now(&mut self) {
        if !self.cancelled && !self.done {
            self.cancelled = true;
            self.done = true;
            self.client.cancel_request(self.req_id);
            self.client.shared.state.lock().pending.remove(&self.req_id);
            // Drain any buffered frames so the sender side disconnects promptly.
            while self.rx.try_recv().is_ok() {}
        }
    }
}

impl Iterator for PeerDirIter {
    type Item = io::Result<Entry>;

    fn next(&mut self) -> Option<Self::Item> {
        if let Some(entry) = self.buffer.pop_front() {
            if self.stale.as_ref().is_some_and(|s| s()) {
                self.cancel_now();
                return None;
            }
            return Some(Ok(entry));
        }
        if self.done {
            return None;
        }
        if let Some(err) = self.pull_next_batch() {
            return Some(Err(err));
        }
        self.buffer.pop_front().map(Ok)
    }
}

impl Drop for PeerDirIter {
    fn drop(&mut self) {
        if !self.done {
            self.cancel_now();
        }
    }
}

// ─── Transport-separated Reconnection & Watch Resynchronization Manager

/// Factory function opening a fresh authenticated peer transport.
pub type StreamFactory = Arc<dyn Fn() -> io::Result<PeerStream> + Send + Sync>;

/// Live connection state for one logical SSH peer (readable in O(1) from the UI thread).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PeerConnState {
    /// Not connected (idle at rest or explicitly disconnected by user).
    Disconnected,
    /// Establishing SSH transport / waking host via WOL / completing `ARKEP001` handshake.
    Connecting {
        /// Latest sanitized stdout preamble status line (e.g. Wake-on-LAN progress).
        detail: Option<String>,
        /// When this connection attempt started.
        since: Instant,
    },
    /// Active multiplexed `arke-peer` session.
    Connected {
        /// Monotonic reconnect epoch (`1` on first connect).
        epoch: u64,
        /// Remote peer process session ID.
        session_id: u64,
        /// Remote operating system.
        os: PeerOs,
        /// Remote peer binary version string.
        peer_version: String,
        /// Negotiated capability bitmask.
        caps: u64,
    },
    /// Re-establishing a previously connected session and resynchronizing watches.
    Reconnecting {
        /// Attempt count (`1`, `2`, ...).
        attempt: u32,
        /// Latest sanitized stdout preamble status line.
        detail: Option<String>,
        /// When this reconnect attempt started.
        since: Instant,
    },
    /// Last connection attempt failed (non-cancelled).
    Error {
        /// Concise diagnostic message.
        message: String,
        /// When the error occurred.
        at: Instant,
    },
}

/// Callback invoked whenever a [`ReconnectingPeer`]'s [`PeerConnState`] transitions.
pub type PeerStateCallback = Arc<dyn Fn(u64, PeerConnState) + Send + Sync>;

struct LogicalWatch {
    remote_path: String,
    local_url_dir: PathBuf,
    on_change: Arc<ChangeCallback>,
    guard: Option<PeerWatchGuard>,
}

/// Coordinated cancellation & explicit-disconnect state (NEVER held across I/O; separate from
/// `connect_lock` so `disconnect()` cancels an in-progress WOL handshake in milliseconds).
#[derive(Default)]
struct ConnectLifecycle {
    /// Monotonic generation bumped on every explicit `disconnect()` or forced reconnect.
    attempt_gen: u64,
    /// Set by explicit user `disconnect()`; suppresses background auto-wake until cleared by
    /// deliberate user action (`allow_connect` / `connect_explicit` / `reconnect_explicit`).
    user_disconnected: bool,
    /// Currently running connect attempt's `(attempt_gen, cancel_flag, abort_handle)`.
    active: Option<(u64, Arc<AtomicBool>, Option<AbortHandle>)>,
}

/// Manages a persistent logical peer session across transport disconnects:
/// - Transport connection and reconnection live separately from published session state and
///   logical watches (`connect_lock` is NEVER acquired by UI-thread queries).
/// - Reconnecting bumps `epoch`, restores all live watches, and emits [`ChangeEvent::Rescan`]
///   to each restored watcher so panes resynchronize cleanly with no stale state.
/// - Destructive/mutating operations and non-rewindable stream writes never silently retry
///   across a disconnect.
pub struct ReconnectingPeer {
    connect: StreamFactory,
    base_opts: ConnectOptions,
    on_state: Option<PeerStateCallback>,
    /// Serializes connection establishment & watch restoration (background threads only).
    connect_lock: Mutex<()>,
    /// Currently published session pointer (held ONLY for instant pointer loads/swaps).
    client: Mutex<Option<Arc<PeerClient>>>,
    /// Current live [`PeerConnState`] (O(1) lock, UI-thread safe).
    state: Mutex<(u64, PeerConnState)>,
    /// Atomic lifecycle/abort coordination (O(1) lock, never held across I/O).
    lifecycle: Mutex<ConnectLifecycle>,
    watches: Mutex<HashMap<u64, LogicalWatch>>,
    next_logical_watch: AtomicU64,
    epoch: AtomicU64,
}

impl ReconnectingPeer {
    /// Creates a new manager with strict default options that connects lazily on first use.
    pub fn new(connect: StreamFactory) -> Arc<Self> {
        Self::with_options(connect, ConnectOptions::strict_default(), None)
    }

    /// Creates a new manager with explicit [`ConnectOptions`] (WOL timeout, preamble scanning,
    /// keepalive) and an optional [`PeerStateCallback`] notified on every state transition.
    pub fn with_options(
        connect: StreamFactory,
        base_opts: ConnectOptions,
        on_state: Option<PeerStateCallback>,
    ) -> Arc<Self> {
        Arc::new(Self {
            connect,
            base_opts,
            on_state,
            connect_lock: Mutex::new(()),
            client: Mutex::default(),
            state: Mutex::new((0, PeerConnState::Disconnected)),
            lifecycle: Mutex::default(),
            watches: Mutex::default(),
            next_logical_watch: AtomicU64::new(1),
            epoch: AtomicU64::new(0),
        })
    }

    /// Monotonic session epoch (incremented on every successful connect/reconnect).
    pub fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::Acquire)
    }

    /// Current live [`PeerConnState`] snapshot (O(1), safe on the UI thread, never connects).
    pub fn state(&self) -> PeerConnState {
        self.state.lock().1.clone()
    }

    /// Whether the user explicitly disconnected this peer (suppressing background auto-wake).
    pub fn is_user_disconnected(&self) -> bool {
        self.lifecycle.lock().user_disconnected
    }

    /// Clears the `user_disconnected` suppression flag (called on deliberate user navigation or
    /// explicit Connect/Reconnect).
    pub fn allow_connect(&self) {
        self.lifecycle.lock().user_disconnected = false;
    }

    /// Synchronously reserves a reconnect generation (UI-thread safe, zero I/O): bumps
    /// `attempt_gen`, clears `user_disconnected`, and cancels any prior in-flight connect attempt
    /// so user click order between `Reconnect` and `Disconnect` is strictly preserved.
    pub fn prepare_reconnect(&self) -> u64 {
        let mut lc = self.lifecycle.lock();
        lc.attempt_gen = lc.attempt_gen.wrapping_add(1);
        lc.user_disconnected = false;
        if let Some((_, flag, _)) = lc.active.as_ref() {
            flag.store(true, Ordering::Release);
        }
        lc.attempt_gen
    }

    /// Synchronously marks the peer user-disconnected (UI-thread safe, zero I/O): bumps
    /// `attempt_gen`, sets `user_disconnected = true`, and flips any active cancel flag so any
    /// earlier queued `Reconnect` cannot execute after a subsequent `Disconnect`.
    pub fn suppress_connect(&self) -> u64 {
        let mut lc = self.lifecycle.lock();
        lc.attempt_gen = lc.attempt_gen.wrapping_add(1);
        lc.user_disconnected = true;
        if let Some((_, flag, _)) = lc.active.as_ref() {
            flag.store(true, Ordering::Release);
        }
        lc.attempt_gen
    }

    /// Current lifecycle attempt generation (UI-thread safe, O(1)).
    pub fn attempt_gen(&self) -> u64 {
        self.lifecycle.lock().attempt_gen
    }

    /// Explicit single-flight user-triggered reconnect that aborts immediately if a newer
    /// `Disconnect` or `Reconnect` superseded `expected_gen`.
    pub fn reconnect_for_gen(self: &Arc<Self>, expected_gen: u64) -> io::Result<Arc<PeerClient>> {
        {
            let lc = self.lifecycle.lock();
            if lc.attempt_gen != expected_gen || lc.user_disconnected {
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "reconnect superseded by newer user action",
                ));
            }
        }
        self.abort_and_clear("user requested reconnect", false);
        self.reconnect()
    }

    fn set_state(&self, expected_gen: Option<u64>, next: PeerConnState) {
        let gen_to_emit = {
            let lc = self.lifecycle.lock();
            if let Some(exp) = expected_gen
                && lc.attempt_gen != exp
            {
                return;
            }
            let cur_gen = lc.attempt_gen;
            let mut st = self.state.lock();
            *st = (cur_gen, next.clone());
            drop(st);
            drop(lc);
            cur_gen
        };
        if let Some(cb) = &self.on_state {
            cb(gen_to_emit, next);
        }
    }

    /// Returns the currently active [`PeerClient`] without ever blocking on network I/O or
    /// reconnecting (safe to call from the UI thread).
    pub fn try_client(&self) -> Option<Arc<PeerClient>> {
        self.client
            .lock()
            .as_ref()
            .filter(|c| !c.is_closed())
            .cloned()
    }

    /// Returns the active [`PeerClient`] or establishes/reconnects one, restoring watches and
    /// emitting [`ChangeEvent::Rescan`] on reconnect. Fails fast if `user_disconnected` is set
    /// unless [`Self::allow_connect`] was called for a deliberate user action.
    pub fn client(self: &Arc<Self>) -> io::Result<Arc<PeerClient>> {
        if let Some(existing) = self.try_client() {
            return Ok(existing);
        }
        if self.is_user_disconnected() {
            return Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "SSH peer disconnected by user",
            ));
        }
        self.reconnect()
    }

    /// Explicit user-triggered connect (clears `user_disconnected` and connects if idle).
    pub fn connect_explicit(self: &Arc<Self>) -> io::Result<Arc<PeerClient>> {
        self.allow_connect();
        self.client()
    }

    /// Explicit single-flight user-triggered reconnect: cancels any in-progress connect or
    /// closes the current session first, then establishes a fresh session.
    pub fn reconnect_explicit(self: &Arc<Self>) -> io::Result<Arc<PeerClient>> {
        self.abort_and_clear("user requested reconnect", false);
        self.reconnect()
    }

    /// Explicitly disconnects this peer, immediately aborting any in-progress WOL/connect
    /// attempt and closing any active session + watch guards so the underlying SSH process tree
    /// tears down right away. Suppresses background auto-reconnection until deliberate user action.
    pub fn disconnect(&self, reason: &str) {
        self.abort_and_clear(reason, true);
    }

    fn abort_and_clear(&self, reason: &str, mark_user_disconnected: bool) {
        let (abort_fn, cancel_flag, new_gen) = {
            let mut lc = self.lifecycle.lock();
            lc.attempt_gen = lc.attempt_gen.wrapping_add(1);
            lc.user_disconnected = mark_user_disconnected;
            let (flag, abort) = match lc.active.take() {
                Some((_, f, a)) => (Some(f), a),
                None => (None, None),
            };
            (abort, flag, lc.attempt_gen)
        };
        if let Some(flag) = cancel_flag {
            flag.store(true, Ordering::Release);
        }
        if let Some(abort) = abort_fn {
            abort();
        }
        let old = self.client.lock().take();
        {
            let mut watches = self.watches.lock();
            for watch in watches.values_mut() {
                watch.guard = None;
            }
        }
        if let Some(old) = old {
            old.close(reason);
        }
        {
            let mut st = self.state.lock();
            *st = (new_gen, PeerConnState::Disconnected);
        }
        if let Some(cb) = &self.on_state {
            cb(new_gen, PeerConnState::Disconnected);
        }
    }

    /// Conditionally disconnects ONLY if `failed` is still the published session (prevents a
    /// delayed error from old session A from killing a healthy replacement session B).
    fn disconnect_if(&self, failed: &Arc<PeerClient>, reason: &str) {
        let matched = {
            let mut slot = self.client.lock();
            if slot.as_ref().is_some_and(|cur| Arc::ptr_eq(cur, failed)) {
                slot.take()
            } else {
                None
            }
        };
        if let Some(old) = matched {
            old.close(reason);
            self.set_state(None, PeerConnState::Disconnected);
        }
    }

    /// Establishes a fresh transport, restores all live logical watches, and fires
    /// [`ChangeEvent::Rescan`] to each restored watcher so UI panes resynchronize.
    #[expect(
        clippy::too_many_lines,
        reason = "atomic lifecycle generation check, stream spawn, handshake status forwarding, and watch resync"
    )]
    pub fn reconnect(self: &Arc<Self>) -> io::Result<Arc<PeerClient>> {
        let connecting = self.connect_lock.lock();
        if let Some(existing) = self.try_client() {
            return Ok(existing);
        }
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let my_gen = {
            let mut lc = self.lifecycle.lock();
            if lc.user_disconnected {
                return Err(io::Error::new(
                    io::ErrorKind::NotConnected,
                    "SSH peer disconnected by user",
                ));
            }
            let g = lc.attempt_gen;
            lc.active = Some((g, Arc::clone(&cancel_flag), None));
            g
        };

        let is_reconnect = self.epoch.load(Ordering::Acquire) > 0;
        let started_at = Instant::now();
        let initial_state = if is_reconnect {
            PeerConnState::Reconnecting {
                attempt: 1,
                detail: None,
                since: started_at,
            }
        } else {
            PeerConnState::Connecting {
                detail: None,
                since: started_at,
            }
        };
        self.set_state(Some(my_gen), initial_state);

        let stream = match (self.connect)() {
            Ok(s) => s,
            Err(err) => {
                self.finish_failed_attempt(my_gen, &err);
                return Err(err);
            }
        };

        // Atomically register the stream's `abort_handle` under `lifecycle`; if `disconnect()`
        // raced while spawning, abort immediately before starting the handshake!
        let early_cancelled = {
            let mut lc = self.lifecycle.lock();
            if lc.attempt_gen == my_gen {
                lc.active = Some((
                    my_gen,
                    Arc::clone(&cancel_flag),
                    stream.abort_handle.clone(),
                ));
                false
            } else {
                true
            }
        };
        if early_cancelled {
            if let Some(abort) = &stream.abort_handle {
                abort();
            }
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "peer connection cancelled",
            ));
        }

        let mut opts = self.base_opts.clone();
        opts.cancel = Some(Arc::clone(&cancel_flag));
        let weak_for_status = Arc::downgrade(self);
        opts.on_status = Some(Arc::new(move |line: &str| {
            if let Some(this) = weak_for_status.upgrade() {
                let next = if is_reconnect {
                    PeerConnState::Reconnecting {
                        attempt: 1,
                        detail: Some(line.to_owned()),
                        since: started_at,
                    }
                } else {
                    PeerConnState::Connecting {
                        detail: Some(line.to_owned()),
                        since: started_at,
                    }
                };
                this.set_state(Some(my_gen), next);
            }
        }));

        let weak_for_close = Arc::downgrade(self);
        opts.on_close = Some(Arc::new(move |_reason: &str| {
            if let Some(this) = weak_for_close.upgrade() {
                let mut slot = this.client.lock();
                if slot.as_ref().is_some_and(|c| c.is_closed()) {
                    slot.take();
                }
                drop(slot);
                // Match against `my_gen` directly so an immediate EOF right after `HelloAck`
                // (even before `epoch` increments) or during watch restoration transitions
                // cleanly to `Disconnected` without ever being dropped.
                this.set_state(Some(my_gen), PeerConnState::Disconnected);
            }
        }));

        let fresh = match PeerClient::connect_with_options(stream, opts) {
            Ok(c) => c,
            Err(err) => {
                self.finish_failed_attempt(my_gen, &err);
                return Err(err);
            }
        };

        // Check `my_gen` and transport liveness before watch restoration and publication so a
        // cancelled or already-closed connect can never resurrect a dead session.
        if self.lifecycle.lock().attempt_gen != my_gen {
            fresh.close("connect cancelled before publication");
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "peer connection cancelled",
            ));
        }
        if fresh.is_closed() {
            let err = io::Error::new(
                io::ErrorKind::BrokenPipe,
                "peer session closed immediately after handshake",
            );
            self.finish_failed_attempt(my_gen, &err);
            return Err(err);
        }

        let prev_epoch = self.epoch.fetch_add(1, Ordering::AcqRel);
        let new_epoch = prev_epoch + 1;

        // Snapshot live logical watches BEFORE publishing `fresh`, while holding `connect_lock`
        // so concurrent reconnects cannot interleave and new watches registered after publication
        // are not wiped out.
        let snapshot: Vec<(u64, String, PathBuf, Arc<ChangeCallback>)> = {
            let mut watches = self.watches.lock();
            watches
                .iter_mut()
                .map(|(&id, w)| {
                    w.guard = None;
                    (
                        id,
                        w.remote_path.clone(),
                        w.local_url_dir.clone(),
                        Arc::clone(&w.on_change),
                    )
                })
                .collect()
        };

        let mut rescans: Vec<Arc<ChangeCallback>> = Vec::new();
        for (id, remote_path, local_url_dir, on_change) in snapshot {
            if fresh.is_closed() {
                break;
            }
            let cb = Arc::clone(&on_change);
            let res = fresh.watch(&remote_path, local_url_dir, Box::new(move |ev| cb(ev)));
            match res {
                Ok(guard) => {
                    let still_live = {
                        let mut watches = self.watches.lock();
                        if let Some(entry) = watches.get_mut(&id) {
                            entry.guard = Some(guard);
                            true
                        } else {
                            false
                        }
                    };
                    if still_live && prev_epoch > 0 {
                        rescans.push(on_change);
                    }
                }
                Err(err) => {
                    log::warn!("failed to restore watch on {remote_path}: {err}");
                    rescans.push(on_change);
                }
            }
        }

        // Final atomic publication under `lifecycle` + `client` lock: if `disconnect()` arrived
        // or the transport died during watch restoration, discard `fresh` cleanly without ever
        // publishing a dead session as `Connected`.
        // Note: `0` = published, `1` = cancelled, `2` = closed.
        let outcome = {
            let mut lc = self.lifecycle.lock();
            if lc.attempt_gen != my_gen {
                drop(lc);
                1u8
            } else if fresh.is_closed() {
                lc.active = None;
                drop(lc);
                2u8
            } else {
                lc.active = None;
                *self.client.lock() = Some(Arc::clone(&fresh));
                drop(lc);
                0u8
            }
        };
        match outcome {
            1 => {
                fresh.close("connect cancelled before publication");
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "peer connection cancelled",
                ));
            }
            2 => {
                let err = io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "peer session closed during watch restoration",
                );
                self.finish_failed_attempt(my_gen, &err);
                return Err(err);
            }
            _ => {}
        }

        let info = fresh.info().clone();
        self.set_state(
            Some(my_gen),
            PeerConnState::Connected {
                epoch: new_epoch,
                session_id: info.session_id,
                os: info.os,
                peer_version: info.peer_version,
                caps: info.caps,
            },
        );
        // Re-check liveness after setting `Connected` so an `on_close` racing between the lock
        // release and `set_state` can never leave a closed client stuck as `Connected`.
        if fresh.is_closed() {
            let mut slot = self.client.lock();
            if slot.as_ref().is_some_and(|c| c.is_closed()) {
                slot.take();
            }
            drop(slot);
            self.set_state(Some(my_gen), PeerConnState::Disconnected);
        }
        drop(connecting);

        for cb in rescans {
            cb(ChangeEvent::Rescan);
        }
        Ok(fresh)
    }

    fn finish_failed_attempt(&self, my_gen: u64, err: &io::Error) {
        let still_current = {
            let mut lc = self.lifecycle.lock();
            if lc.attempt_gen == my_gen {
                lc.active = None;
                true
            } else {
                false
            }
        };
        if still_current && err.kind() != io::ErrorKind::Interrupted {
            self.set_state(
                Some(my_gen),
                PeerConnState::Error {
                    message: err.to_string(),
                    at: Instant::now(),
                },
            );
        }
    }

    /// Registers a logical watch that survives transport reconnects and automatically triggers
    /// [`ChangeEvent::Rescan`] upon restoration.
    pub fn watch(
        self: &Arc<Self>,
        remote_path: &str,
        local_url_dir: PathBuf,
        on_change: ChangeCallback,
    ) -> io::Result<ReconnectingWatchGuard> {
        let on_change = Arc::new(on_change);
        let id = self.next_logical_watch.fetch_add(1, Ordering::Relaxed);
        // Serialize briefly against reconnects so a newly registered watch cannot attach to an
        // obsolete session right before `reconnect` snapshots the watch table.
        let guard_conn = self.connect_lock.lock();
        let Some(client) = self.try_client() else {
            drop(guard_conn);
            return self.watch_after_connect(id, remote_path, local_url_dir, on_change);
        };
        let cb = Arc::clone(&on_change);
        let guard = client.watch(
            remote_path,
            local_url_dir.clone(),
            Box::new(move |ev| cb(ev)),
        )?;
        self.watches.lock().insert(
            id,
            LogicalWatch {
                remote_path: remote_path.to_owned(),
                local_url_dir,
                on_change,
                guard: Some(guard),
            },
        );
        drop(guard_conn);
        Ok(ReconnectingWatchGuard {
            peer: Arc::clone(self),
            id,
        })
    }

    fn watch_after_connect(
        self: &Arc<Self>,
        id: u64,
        remote_path: &str,
        local_url_dir: PathBuf,
        on_change: Arc<ChangeCallback>,
    ) -> io::Result<ReconnectingWatchGuard> {
        if self.is_user_disconnected() {
            return Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "SSH peer disconnected by user",
            ));
        }
        let _ = self.reconnect()?;
        let guard_conn = self.connect_lock.lock();
        let client = self
            .try_client()
            .ok_or_else(|| io::Error::new(io::ErrorKind::BrokenPipe, "SSH peer disconnected"))?;
        let cb = Arc::clone(&on_change);
        let guard = client.watch(
            remote_path,
            local_url_dir.clone(),
            Box::new(move |ev| cb(ev)),
        )?;
        self.watches.lock().insert(
            id,
            LogicalWatch {
                remote_path: remote_path.to_owned(),
                local_url_dir,
                on_change,
                guard: Some(guard),
            },
        );
        drop(guard_conn);
        Ok(ReconnectingWatchGuard {
            peer: Arc::clone(self),
            id,
        })
    }

    /// Runs an **idempotent read-only** operation, reconnecting once if the connection was lost.
    pub fn run_read<T>(
        self: &Arc<Self>,
        mut op: impl FnMut(&Arc<PeerClient>) -> io::Result<T>,
    ) -> io::Result<T> {
        for attempt in 0..2 {
            let client = self.client()?;
            match op(&client) {
                Err(err) if is_transport_loss(&err) && attempt == 0 => {
                    self.disconnect_if(&client, "transport lost during read");
                    if self.is_user_disconnected() {
                        return Err(err);
                    }
                }
                other => return other,
            }
        }
        Err(io::Error::new(
            io::ErrorKind::BrokenPipe,
            "SSH peer disconnected",
        ))
    }

    /// Runs a **mutating / destructive** or **non-rewindable streaming** operation WITHOUT silent
    /// replay on disconnect.
    pub fn run_mutation<T>(
        self: &Arc<Self>,
        op: impl FnOnce(&Arc<PeerClient>) -> io::Result<T>,
    ) -> io::Result<T> {
        let client = self.client()?;
        op(&client)
    }
}

/// RAII handle for a logical watch registered on a [`ReconnectingPeer`].
pub struct ReconnectingWatchGuard {
    peer: Arc<ReconnectingPeer>,
    id: u64,
}

impl Drop for ReconnectingWatchGuard {
    fn drop(&mut self) {
        self.peer.watches.lock().remove(&self.id);
    }
}

fn is_transport_loss(err: &io::Error) -> bool {
    matches!(
        err.kind(),
        io::ErrorKind::BrokenPipe
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::UnexpectedEof
    )
}

const fn is_terminal_response(resp: &Response) -> bool {
    matches!(
        resp,
        Response::HelloAck { .. }
            | Response::Pong { .. }
            | Response::Ok
            | Response::Error { .. }
            | Response::Cancelled
            | Response::ListDone { .. }
            | Response::StatResult(_)
            | Response::DirSizeDone { .. }
            | Response::WatchAck { .. }
            | Response::Bytes(_)
            | Response::FileDone { .. }
            | Response::WriteFileReady { .. }
            | Response::WriteFileAck { .. }
            | Response::WriteFileCommitted { .. }
    )
}

fn expect_ok(resp: Response) -> io::Result<()> {
    match resp {
        Response::Ok => Ok(()),
        Response::Error { kind, message } => Err(io::Error::new(kind.to_io_kind(), message)),
        other => Err(unexpected_resp(other)),
    }
}

fn unexpected_resp(resp: Response) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("unexpected peer response: {resp:?}"),
    )
}

fn wire_watch_to_change_event(base_dir: &Path, event: WireWatchEvent) -> ChangeEvent {
    match event {
        WireWatchEvent::Rescan => ChangeEvent::Rescan,
        WireWatchEvent::Changed(changes) => {
            let mut mapped = Vec::with_capacity(changes.len());
            for c in changes {
                match c {
                    WireChange::Unknown(name) => {
                        if !crate::path_map::is_plain_leaf_name(&name) {
                            return ChangeEvent::Rescan;
                        }
                        mapped.push(Change::Unknown(base_dir.join(name)));
                    }
                    WireChange::Removed(name) => {
                        if !crate::path_map::is_plain_leaf_name(&name) {
                            return ChangeEvent::Rescan;
                        }
                        mapped.push(Change::Removed(base_dir.join(name)));
                    }
                    WireChange::Present(entry) => {
                        if !crate::path_map::is_plain_leaf_name(&entry.name) {
                            return ChangeEvent::Rescan;
                        }
                        let p = base_dir.join(&entry.name);
                        mapped.push(Change::Present(p, entry.into_entry()));
                    }
                }
            }
            ChangeEvent::Changed(mapped)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::{ServerConfig, serve_stdio};
    use arke_core::fs::RealFs;

    /// In-memory duplex byte pipe built over `flume` channels for deterministic client/server tests.
    struct PipeReader {
        rx: flume::Receiver<Vec<u8>>,
        buf: Vec<u8>,
        pos: usize,
    }

    struct PipeWriter {
        tx: flume::Sender<Vec<u8>>,
    }

    fn pipe() -> (PipeReader, PipeWriter) {
        let (tx, rx) = flume::bounded(64);
        (
            PipeReader {
                rx,
                buf: Vec::new(),
                pos: 0,
            },
            PipeWriter { tx },
        )
    }

    impl Read for PipeReader {
        fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
            if self.pos >= self.buf.len() {
                match self.rx.recv() {
                    Ok(chunk) => {
                        self.buf = chunk;
                        self.pos = 0;
                    }
                    Err(_) => return Ok(0),
                }
            }
            let avail = &self.buf[self.pos..];
            let n = avail.len().min(out.len());
            out[..n].copy_from_slice(&avail[..n]);
            self.pos += n;
            Ok(n)
        }
    }

    impl Write for PipeWriter {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            if data.is_empty() {
                return Ok(0);
            }
            self.tx
                .send(data.to_vec())
                .map_err(|_closed| io::Error::new(io::ErrorKind::BrokenPipe, "pipe closed"))?;
            Ok(data.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn spawn_in_memory_peer(root: PathBuf, inject_delay: Option<Duration>) -> Arc<PeerClient> {
        let (c_rx, s_tx) = pipe();
        let (s_rx, c_tx) = pipe();
        let cfg = ServerConfig {
            root_override: Some(root),
            inject_delay,
        };
        std::thread::spawn(move || {
            let _ = serve_stdio(s_rx, s_tx, Arc::new(RealFs), cfg);
        });
        PeerClient::connect(PeerStream {
            reader: Box::new(c_rx),
            writer: Box::new(c_tx),
            stderr_tail: None,
            abort_handle: None,
        })
        .unwrap()
    }

    #[test]
    fn proof1_and_proof3_streaming_batches_and_generation_cancel() {
        let tmp = tempfile::tempdir().unwrap();
        for i in 0..600 {
            std::fs::write(tmp.path().join(format!("item_{i:04}.txt")), b"x").unwrap();
        }
        let client =
            spawn_in_memory_peer(tmp.path().to_path_buf(), Some(Duration::from_millis(60)));
        let stale_flag = Arc::new(AtomicBool::new(false));
        let sf = Arc::clone(&stale_flag);
        let iter = client
            .list_dir_stream("/", 42, Some(Box::new(move || sf.load(Ordering::Acquire))))
            .unwrap();
        let mut seen = 0usize;
        for item in iter {
            let _ = item.unwrap();
            seen += 1;
            if seen == 50 {
                stale_flag.store(true, Ordering::Release);
                client.cancel_generation(42);
            }
        }
        assert!(seen < 600, "cancelled stream should stop early, saw {seen}");
        // Connection remains healthy for subsequent generations!
        assert_eq!(client.ping(7).unwrap(), 7);
    }

    #[test]
    fn proof2_folder_size_matches_local_with_progress_and_cancel() {
        let tmp = tempfile::tempdir().unwrap();
        let sub = tmp.path().join("tree");
        std::fs::create_dir_all(sub.join("a/b")).unwrap();
        std::fs::write(sub.join("f1.bin"), vec![1u8; 10_000]).unwrap();
        std::fs::write(sub.join("a/f2.bin"), vec![2u8; 25_000]).unwrap();
        std::fs::write(sub.join("a/b/f3.bin"), vec![3u8; 7_500]).unwrap();

        let local = arke_core::dirsize::dir_size(&RealFs, &sub, &AtomicBool::new(false)).unwrap();
        let client = spawn_in_memory_peer(tmp.path().to_path_buf(), None);
        let progress_calls = Arc::new(AtomicU64::new(0));
        let pc = Arc::clone(&progress_calls);
        let remote = client
            .scan_dir_size(
                "/tree",
                1,
                &AtomicBool::new(false),
                Some(&move |bytes| {
                    if bytes > 0 {
                        pc.fetch_add(1, Ordering::Relaxed);
                    }
                }),
            )
            .unwrap();
        assert_eq!(remote.bytes, local.bytes);
        assert_eq!(remote.files, local.files);
        assert_eq!(remote.bytes, 42_500);
        assert!(progress_calls.load(Ordering::Relaxed) >= 1);

        // Slow scan cancels promptly.
        let slow = spawn_in_memory_peer(tmp.path().to_path_buf(), Some(Duration::from_millis(80)));
        let cancel = Arc::new(AtomicBool::new(false));
        let c2 = Arc::clone(&cancel);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(40));
            c2.store(true, Ordering::Release);
        });
        let err = slow.scan_dir_size("/tree", 2, &cancel, None).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::Interrupted);
    }

    #[test]
    fn proof4_slow_operation_does_not_block_independent_pane() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir(tmp.path().join("slow")).unwrap();
        std::fs::create_dir(tmp.path().join("fast")).unwrap();
        for i in 0..400 {
            std::fs::write(tmp.path().join("slow").join(format!("s{i:03}.txt")), b"a").unwrap();
        }
        std::fs::write(tmp.path().join("fast/hello.txt"), b"hi").unwrap();

        let client =
            spawn_in_memory_peer(tmp.path().to_path_buf(), Some(Duration::from_millis(120)));
        let c_slow = Arc::clone(&client);
        let slow_handle = std::thread::spawn(move || {
            let iter = c_slow.list_dir_stream("/slow", 1, None).unwrap();
            iter.count()
        });
        std::thread::sleep(Duration::from_millis(20));
        let t0 = std::time::Instant::now();
        let st = client.stat("/fast/hello.txt").unwrap();
        let fast_elapsed = t0.elapsed();
        assert_eq!(&*st.name, "hello.txt");
        assert!(
            fast_elapsed < Duration::from_millis(100),
            "fast pane stat blocked by slow listing: {fast_elapsed:?}"
        );
        assert_eq!(slow_handle.join().unwrap(), 400);
    }

    #[test]
    fn proof5_disconnect_reconnect_restores_watch_and_emits_rescan_without_replaying_mutations() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        let peer = ReconnectingPeer::new(Arc::new(move || {
            let (c_rx, s_tx) = pipe();
            let (s_rx, c_tx) = pipe();
            let cfg = ServerConfig {
                root_override: Some(root.clone()),
                inject_delay: None,
            };
            std::thread::spawn(move || {
                let _ = serve_stdio(s_rx, s_tx, Arc::new(RealFs), cfg);
            });
            Ok(PeerStream {
                reader: Box::new(c_rx),
                writer: Box::new(c_tx),
                stderr_tail: None,
                abort_handle: None,
            })
        }));

        let rescans = Arc::new(AtomicU64::new(0));
        let r_cnt = Arc::clone(&rescans);
        let _guard = peer
            .watch(
                "/",
                PathBuf::from("arke-ssh://u@host"),
                Box::new(move |ev| {
                    if matches!(ev, ChangeEvent::Rescan) {
                        r_cnt.fetch_add(1, Ordering::Relaxed);
                    }
                }),
            )
            .unwrap();
        assert_eq!(peer.epoch(), 1);
        assert_eq!(rescans.load(Ordering::Relaxed), 0);

        // Simulate user disconnect: background auto-connect is suppressed until explicit reconnect;
        // explicit reconnect bumps epoch, restores watch, and emits Rescan!
        peer.disconnect("simulated network drop");
        assert!(peer.is_user_disconnected());
        assert_eq!(
            peer.client().err().unwrap().kind(),
            io::ErrorKind::NotConnected
        );
        let client2 = peer.reconnect_explicit().unwrap();
        assert_eq!(peer.epoch(), 2);
        assert_eq!(rescans.load(Ordering::Relaxed), 1);
        assert_eq!(client2.ping(99).unwrap(), 99);
    }

    #[test]
    fn proof6_safe_upload_and_download_verify_sha256_and_collision() {
        let tmp = tempfile::tempdir().unwrap();
        let remote_root = tmp.path().join("remote");
        let local_root = tmp.path().join("local");
        std::fs::create_dir_all(&remote_root).unwrap();
        std::fs::create_dir_all(&local_root).unwrap();

        let client = spawn_in_memory_peer(remote_root.clone(), None);
        let payload = b"hello ssh peer safe transfer \xE6\x97\xA5\xE6\x9C\xAC\xE8\xAA\x9E".to_vec();
        let mut cursor = io::Cursor::new(payload.clone());
        let (n, sha) = client
            .upload_file_safe(
                "/uploaded.bin",
                &mut cursor,
                Some(payload.len() as u64),
                false,
                None,
                &|| false,
                &mut |_| {},
            )
            .unwrap();
        assert_eq!(n, payload.len() as u64);
        assert_eq!(
            std::fs::read(remote_root.join("uploaded.bin")).unwrap(),
            payload
        );

        // Collision refused when overwrite == false.
        let mut cursor2 = io::Cursor::new(b"clobber".to_vec());
        let err = client
            .upload_file_safe(
                "/uploaded.bin",
                &mut cursor2,
                Some(7),
                false,
                None,
                &|| false,
                &mut |_| {},
            )
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(
            std::fs::read(remote_root.join("uploaded.bin")).unwrap(),
            payload
        );

        // Safe download verifies SHA-256 and leaves no `.arke-part-*` files.
        let dest = local_root.join("downloaded.bin");
        let done = client
            .download_file_safe(
                "/uploaded.bin",
                &dest,
                CollisionPolicy::FailIfExists,
                None,
                &|| false,
                &mut |_| {},
            )
            .unwrap();
        assert_eq!(done.sha256, sha);
        assert_eq!(std::fs::read(&dest).unwrap(), payload);
    }

    #[test]
    fn read_head_rejects_oversized_request_without_breaking_session() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("f.bin"), b"hello").unwrap();
        let client = spawn_in_memory_peer(tmp.path().to_path_buf(), None);
        let err = client.read_head("/f.bin", 2 * 1024 * 1024).unwrap_err();
        assert!(
            err.to_string().contains("limit"),
            "expected size-limit rejection, got {err}"
        );
        // Session stays alive and usable after rejected oversized request.
        assert_eq!(client.read_head("/f.bin", 5).unwrap(), b"hello");
        assert_eq!(client.ping(123).unwrap(), 123);
    }

    #[test]
    fn delete_refuses_root_and_symlink_escape_is_blocked() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("sandbox");
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("secret.txt"), b"topsecret").unwrap();

        #[cfg(unix)]
        std::os::unix::fs::symlink(outside.join("secret.txt"), root.join("escape.txt")).unwrap();

        let client = spawn_in_memory_peer(root.clone(), None);
        let err = client.delete("/", true).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert!(root.exists());

        #[cfg(unix)]
        {
            let err = client.read_head("/escape.txt", 32).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        }
    }

    #[test]
    fn stalled_stream_is_cancelled_without_blocking_other_requests() {
        let tmp = tempfile::tempdir().unwrap();
        // Enough entries for > 32 batches (32 * 256 = 8192 entries) so a stalled consumer
        // overflows its per-request channel (`REQ_CHANNEL_CAP = 32`).
        for i in 0..9000 {
            std::fs::write(tmp.path().join(format!("e_{i:05}")), b"").unwrap();
        }
        let client = spawn_in_memory_peer(tmp.path().to_path_buf(), None);
        // Prime first batch, then leave `stalled` unread so its channel fills up.
        let _stalled = client.list_dir_stream("/", 7, None).unwrap();
        std::thread::sleep(Duration::from_millis(80));

        // Unrelated control request must NOT deadlock even with a stalled stream!
        let t0 = std::time::Instant::now();
        assert_eq!(client.ping(55).unwrap(), 55);
        assert!(
            t0.elapsed() < Duration::from_secs(2),
            "ping blocked by stalled stream: {:?}",
            t0.elapsed()
        );
    }

    #[test]
    fn version_mismatch_fails_handshake_with_unsupported() {
        let (c_rx, mut s_tx) = pipe();
        let (mut s_rx, c_tx) = pipe();
        std::thread::spawn(move || {
            let _ = s_tx.write_all(crate::proto::STREAM_PREFACE);
            let mut preface = [0u8; 8];
            let _ = s_rx.read_exact(&mut preface);
            let req = crate::proto::read_frame(&mut s_rx).unwrap();
            let env = crate::proto::RequestEnvelope::decode(&req).unwrap();
            let bad_ack = ResponseEnvelope {
                req_id: env.req_id,
                nav_gen: 0,
                body: Response::HelloAck {
                    version: 99,
                    caps: 0,
                    os: crate::proto::PeerOs::Linux,
                    case_folding_default: false,
                    peer_version: "99.0".to_owned(),
                    session_id: 1,
                },
            };
            let _ = crate::proto::write_frame(&mut s_tx, &bad_ack.encode());
        });
        let err = PeerClient::connect(PeerStream {
            reader: Box::new(c_rx),
            writer: Box::new(c_tx),
            stderr_tail: None,
            abort_handle: None,
        })
        .err()
        .unwrap();
        assert_eq!(err.kind(), io::ErrorKind::Unsupported);
    }

    #[test]
    fn connects_through_wol_stdout_preamble_and_reports_live_status() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        let (c_rx, mut s_tx) = pipe();
        let (s_rx, c_tx) = pipe();
        std::thread::spawn(move || {
            let _ = s_tx.write_all(b"[2026-12-30] Waking spzeni1 via Wake-on-LAN\n");
            let _ = s_tx.write_all(b"[2026-12-30] spzeni1 is ready (woke, 2s).\n");
            let cfg = ServerConfig {
                root_override: Some(root),
                inject_delay: None,
            };
            let _ = serve_stdio(s_rx, s_tx, Arc::new(RealFs), cfg);
        });
        let seen = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen_cb = Arc::clone(&seen);
        let mut opts = ConnectOptions::strict_default();
        opts.preamble_max_bytes = 64 * 1024;
        opts.on_status = Some(Arc::new(move |line: &str| {
            seen_cb.lock().push(line.to_owned());
        }));
        let client = PeerClient::connect_with_options(
            PeerStream {
                reader: Box::new(c_rx),
                writer: Box::new(c_tx),
                stderr_tail: None,
                abort_handle: None,
            },
            opts,
        )
        .unwrap();
        assert_eq!(client.ping(7).unwrap(), 7);
        let lines = seen.lock().clone();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].contains("Waking spzeni1"));
        assert!(lines[1].contains("spzeni1 is ready"));
    }

    #[test]
    fn disconnect_during_connecting_cancels_immediately_and_never_sets_error() {
        let aborted = Arc::new(AtomicBool::new(false));
        let aborted_factory = Arc::clone(&aborted);
        let peer = ReconnectingPeer::with_options(
            Arc::new(move || {
                let (c_rx, s_tx) = pipe();
                let (s_rx, c_tx) = pipe();
                let pipes_hold = Arc::new(Mutex::new(Some((s_tx, s_rx))));
                let pipes_abort = Arc::clone(&pipes_hold);
                let ab = Arc::clone(&aborted_factory);
                let abort_handle: AbortHandle = Arc::new(move || {
                    ab.store(true, Ordering::Release);
                    let _ = pipes_abort.lock().take();
                });
                Ok(PeerStream {
                    reader: Box::new(c_rx),
                    writer: Box::new(c_tx),
                    stderr_tail: None,
                    abort_handle: Some(abort_handle),
                })
            }),
            ConnectOptions {
                handshake_timeout: Duration::from_secs(30),
                preamble_max_bytes: 64 * 1024,
                ..ConnectOptions::strict_default()
            },
            None,
        );

        let p2 = Arc::clone(&peer);
        let t0 = Instant::now();
        let handle = std::thread::spawn(move || p2.connect_explicit().err());
        std::thread::sleep(Duration::from_millis(60));
        assert!(matches!(peer.state(), PeerConnState::Connecting { .. }));
        peer.disconnect("user cancelled wake");
        let err = handle.join().unwrap().unwrap();
        assert_eq!(err.kind(), io::ErrorKind::Interrupted);
        assert!(aborted.load(Ordering::Acquire));
        assert!(t0.elapsed() < Duration::from_secs(2));
        assert_eq!(peer.state(), PeerConnState::Disconnected);
    }

    #[cfg(unix)]
    #[test]
    fn stat_allows_dangling_symlink_inside_root() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("sandbox");
        std::fs::create_dir_all(&root).unwrap();
        std::os::unix::fs::symlink("/nonexistent/target", root.join("dangling")).unwrap();
        let client = spawn_in_memory_peer(root, None);
        let entry = client.stat("/dangling").unwrap();
        assert_eq!(&*entry.name, "dangling");
        assert!(matches!(entry.kind, arke_core::EntryKind::Link { .. }));
    }
}
