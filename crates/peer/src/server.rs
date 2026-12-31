// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! Headless peer server loop running over SSH `exec` stdio.
//!
//! Architecture:
//! - A single reader loop decodes [`RequestEnvelope`] frames from `stdin`.
//! - Control frames (`Cancel`, `CancelGeneration`, `Ping`, `Unwatch`, `WriteFileAbort`) are
//!   handled immediately without blocking behind slow filesystem walks.
//! - Long-running/streaming operations (`ListDir`, `ScanDirSize`, `ReadFile`) run on bounded
//!   worker threads (capped by [`MAX_CONCURRENT_WORKERS`]) and push frames into a bounded
//!   outbound channel drained by a single dedicated writer thread so `stdout` frames never
//!   interleave and memory remains bounded.
//! - All session-scoped state (active directory watches, staged `.arke-part-*` uploads, and
//!   cancellation flags) is torn down cleanly as soon as `stdin` reaches EOF.

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime};

use arke_core::dirsize::{DirSize, SizeWalk, dir_size_tree_with};
use arke_core::fs::{Change, ChangeEvent, Fs};
use parking_lot::{Condvar, Mutex};
use sha2::{Digest as _, Sha256};

use crate::partfile::{CollisionPolicy, SafePartFile};
use crate::path_map::{
    ResolvedPath, list_windows_drives, normalize_url_path, os_path_to_url, resolve_peer_path,
    resolve_peer_path_nofollow,
};
use crate::proto::{
    ALL_CAPS, DEFAULT_CHUNK_SIZE, DEFAULT_LIST_BATCH, DEFAULT_LIST_BATCH_MS,
    DEFAULT_SIZE_PROGRESS_MS, MIN_PROTOCOL_VERSION, PROTOCOL_VERSION, PeerOs, Request,
    RequestEnvelope, Response, ResponseEnvelope, WireChange, WireEntry, WireErrorKind, WireTime,
    WireWatchEvent, read_frame, read_preface, write_frame, write_preface,
};

/// Maximum concurrent heavy/streaming worker threads per peer session.
const MAX_CONCURRENT_WORKERS: usize = 8;
/// Hard cap on total live worker threads (active + short ops) so overload fails closed instead of
/// spawning unbounded OS threads.
const MAX_LIVE_THREADS: usize = 24;
/// Maximum simultaneous session-scoped watches.
const MAX_WATCHES: usize = 256;
/// Maximum simultaneous staged uploads.
const MAX_UPLOADS: usize = 32;
/// Maximum changes in a single `WatchEvent::Changed` frame before degrading to `Rescan`.
const MAX_WATCH_CHANGES_FRAME: usize = 512;

/// Bounded outbound response queue depth (backpressure against slow SSH links).
const OUTBOUND_QUEUE_CAP: usize = 64;

/// Maximum chunk / `ReadHead` payload size (1 MiB, well under `MAX_FRAME` with envelope overhead).
const MAX_READ_CHUNK: usize = 1024 * 1024;

/// Server configuration.
#[derive(Clone, Debug, Default)]
pub struct ServerConfig {
    /// Optional sandbox root directory (used for disposable test fixtures).
    pub root_override: Option<PathBuf>,
    /// Optional artificial delay per streamed listing batch or folder-size step (for latency
    /// and cancellation testing).
    pub inject_delay: Option<Duration>,
}

/// Bounded worker concurrency limiter (uses `parking_lot`, never `std::sync`).
struct ConcurrencyGate {
    active: Mutex<usize>,
    cv: Condvar,
    limit: usize,
}

impl ConcurrencyGate {
    const fn new(limit: usize) -> Self {
        Self {
            active: Mutex::new(0),
            cv: Condvar::new(),
            limit,
        }
    }

    fn acquire(self: &Arc<Self>, cancel: &AtomicBool) -> Option<GateGuard> {
        let mut active = self.active.lock();
        while *active >= self.limit {
            if cancel.load(Ordering::Acquire) {
                return None;
            }
            let _ = self.cv.wait_for(&mut active, Duration::from_millis(25));
        }
        *active += 1;
        drop(active);
        Some(GateGuard {
            gate: Arc::clone(self),
        })
    }

    fn try_acquire(self: &Arc<Self>) -> Option<GateGuard> {
        let mut active = self.active.lock();
        if *active >= self.limit {
            return None;
        }
        *active += 1;
        drop(active);
        Some(GateGuard {
            gate: Arc::clone(self),
        })
    }
}

struct GateGuard {
    gate: Arc<ConcurrencyGate>,
}

impl Drop for GateGuard {
    fn drop(&mut self) {
        let mut active = self.gate.active.lock();
        *active = active.saturating_sub(1);
        drop(active);
        self.gate.cv.notify_one();
    }
}

/// Active per-request cancellation registry.
#[derive(Default)]
struct CancelRegistry {
    /// `req_id -> (nav_gen, cancel_flag)`.
    active: Mutex<HashMap<u64, (u64, Arc<AtomicBool>)>>,
}

impl CancelRegistry {
    fn register(&self, req_id: u64, nav_gen: u64) -> Arc<AtomicBool> {
        let flag = Arc::new(AtomicBool::new(false));
        self.active
            .lock()
            .insert(req_id, (nav_gen, Arc::clone(&flag)));
        flag
    }

    fn remove(&self, req_id: u64) {
        self.active.lock().remove(&req_id);
    }

    fn cancel_req(&self, target_req_id: u64) {
        if let Some((_, flag)) = self.active.lock().get(&target_req_id) {
            flag.store(true, Ordering::Release);
        }
    }

    fn cancel_generation(&self, target_nav_gen: u64) {
        if target_nav_gen == 0 {
            return;
        }
        let guard = self.active.lock();
        for (nav_gen, flag) in guard.values() {
            if *nav_gen == target_nav_gen {
                flag.store(true, Ordering::Release);
            }
        }
    }

    fn cancel_all(&self) {
        let guard = self.active.lock();
        for (_, flag) in guard.values() {
            flag.store(true, Ordering::Release);
        }
    }
}

/// Generates a unique per-session ID (PID in high 32 bits, monotonic counter in low 32 bits).
fn next_session_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let seq = NEXT.fetch_add(1, Ordering::Relaxed) & 0xFFFF_FFFF;
    (u64::from(std::process::id()) << 32) | seq
}

/// Runs the peer protocol over `reader`/`writer` until EOF or fatal stream error.
///
/// Guarantees that all session-scoped watches and uncommitted `.arke-part-*` staging files are
/// dropped before returning.
#[expect(
    clippy::too_many_lines,
    reason = "single top-level handshake, dispatch loop, and guaranteed session cleanup"
)]
pub fn serve_stdio<R, W>(
    mut reader: R,
    mut writer: W,
    fs: Arc<dyn Fs>,
    config: ServerConfig,
) -> io::Result<()>
where
    R: Read + Send,
    W: Write + Send + 'static,
{
    write_preface(&mut writer)?;
    read_preface(&mut reader)?;

    // Handshake: first frame must be `Request::Hello`.
    let first_bytes = read_frame(&mut reader)?;
    let first = RequestEnvelope::decode(&first_bytes).ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidData, "malformed initial peer frame")
    })?;
    let Request::Hello {
        min_version,
        max_version,
        caps,
        client_version,
    } = first.body
    else {
        let err = ResponseEnvelope {
            req_id: first.req_id,
            nav_gen: first.nav_gen,
            body: Response::Error {
                kind: WireErrorKind::InvalidInput,
                message: "first message must be Hello".into(),
            },
        };
        let _ = write_frame(&mut writer, &err.encode());
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "first message was not Hello",
        ));
    };

    let agreed_version = max_version.min(PROTOCOL_VERSION);
    if agreed_version < MIN_PROTOCOL_VERSION || agreed_version < min_version {
        let err = ResponseEnvelope {
            req_id: first.req_id,
            nav_gen: first.nav_gen,
            body: Response::Error {
                kind: WireErrorKind::Unsupported,
                message: format!(
                    "incompatible protocol version: client [{min_version}..={max_version}], peer [{MIN_PROTOCOL_VERSION}..={PROTOCOL_VERSION}]"
                ),
            },
        };
        let _ = write_frame(&mut writer, &err.encode());
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "protocol version mismatch",
        ));
    }

    let session_id = next_session_id();
    let agreed_caps = caps & ALL_CAPS;
    log::info!(
        "arke-peer session {session_id}: client={client_version}, v={agreed_version}, caps=0x{agreed_caps:x}"
    );
    let ack = ResponseEnvelope {
        req_id: first.req_id,
        nav_gen: first.nav_gen,
        body: Response::HelloAck {
            version: agreed_version,
            caps: agreed_caps,
            os: PeerOs::current(),
            peer_version: env!("CARGO_PKG_VERSION").to_owned(),
            session_id,
            case_folding_default: cfg!(windows),
        },
    };
    write_frame(&mut writer, &ack.encode())?;

    // Dedicated writer thread so worker threads and watch callbacks never interleave bytes.
    // `writer_stop` guarantees bounded teardown on stdin EOF even if a detached commit/delete
    // worker still holds an `out_tx` clone while finishing `sync_all` or `remove_dir_all`.
    let (out_tx, out_rx) = flume::bounded::<ResponseEnvelope>(OUTBOUND_QUEUE_CAP);
    let writer_stop = Arc::new(AtomicBool::new(false));
    let writer_stop_bg = Arc::clone(&writer_stop);
    let writer_handle = std::thread::Builder::new()
        .name(format!("peer-writer-{session_id}"))
        .spawn(move || {
            let mut writer = writer;
            loop {
                let env = match out_rx.recv_timeout(Duration::from_millis(50)) {
                    Ok(env) => env,
                    Err(flume::RecvTimeoutError::Timeout) => {
                        if writer_stop_bg.load(Ordering::Acquire) {
                            break;
                        }
                        continue;
                    }
                    Err(flume::RecvTimeoutError::Disconnected) => break,
                };
                let encoded = env.encode();
                match write_frame(&mut writer, &encoded) {
                    Ok(()) => {}
                    Err(err) if err.kind() == io::ErrorKind::InvalidInput => {
                        // Never silently kill the writer on an oversized single response; send a
                        // bounded error or Rescan instead so the session stays healthy.
                        log::warn!("peer-writer rejected oversized frame: {err}");
                        let fallback = if env.req_id == 0 {
                            if let Response::WatchEvent { watch_id, .. } = env.body {
                                ResponseEnvelope {
                                    req_id: 0,
                                    nav_gen: 0,
                                    body: Response::WatchEvent {
                                        watch_id,
                                        event: WireWatchEvent::Rescan,
                                    },
                                }
                            } else {
                                continue;
                            }
                        } else {
                            err_resp(
                                env.req_id,
                                env.nav_gen,
                                WireErrorKind::TooLarge,
                                "response exceeded maximum frame size",
                            )
                        };
                        if write_frame(&mut writer, &fallback.encode()).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        })?;

    let cancels = Arc::new(CancelRegistry::default());
    let gate = Arc::new(ConcurrencyGate::new(MAX_CONCURRENT_WORKERS));
    let thread_cap = Arc::new(ConcurrencyGate::new(MAX_LIVE_THREADS));
    let mut watches: HashMap<u64, Box<dyn Send>> = HashMap::new();
    let mut uploads: HashMap<u64, SafePartFile> = HashMap::new();
    let mut next_upload_id: u64 = 1;

    let loop_res = loop {
        let frame = match read_frame(&mut reader) {
            Ok(frame) => frame,
            Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => break Ok(()),
            Err(err) => break Err(err),
        };
        let Some(env) = RequestEnvelope::decode(&frame) else {
            break Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "malformed peer request frame",
            ));
        };
        let req_id = env.req_id;
        let nav_gen = env.nav_gen;

        match env.body {
            Request::Hello { .. } => {
                let _ = out_tx.send(err_resp(
                    req_id,
                    nav_gen,
                    WireErrorKind::InvalidInput,
                    "duplicate Hello",
                ));
            }
            Request::Ping { seq } => {
                let _ = out_tx.send(ResponseEnvelope {
                    req_id,
                    nav_gen,
                    body: Response::Pong { seq },
                });
            }
            Request::Cancel { target_req_id } => {
                cancels.cancel_req(target_req_id);
            }
            Request::CancelGeneration { target_nav_gen } => {
                cancels.cancel_generation(target_nav_gen);
            }
            Request::ListDir {
                path,
                batch_size,
                max_batch_ms,
            } => {
                let Some(thread_guard) = thread_cap.try_acquire() else {
                    let _ = out_tx.send(err_resp(
                        req_id,
                        nav_gen,
                        WireErrorKind::Other,
                        "peer overloaded: too many concurrent requests",
                    ));
                    continue;
                };
                let cancel = cancels.register(req_id, nav_gen);
                let cancels_w = Arc::clone(&cancels);
                let gate_w = Arc::clone(&gate);
                let fs_w = Arc::clone(&fs);
                let out_w = out_tx.clone();
                let cfg_w = config.clone();
                if !spawn_worker("peer-list", move || {
                    let _thread_guard = thread_guard;
                    let slot = gate_w.acquire(&cancel);
                    if slot.is_none() || cancel.load(Ordering::Acquire) {
                        let _ = out_w.send(ResponseEnvelope {
                            req_id,
                            nav_gen,
                            body: Response::Cancelled,
                        });
                    } else {
                        handle_list_dir(
                            req_id,
                            nav_gen,
                            &path,
                            batch_size,
                            max_batch_ms,
                            &*fs_w,
                            &cfg_w,
                            &cancel,
                            &out_w,
                        );
                    }
                    drop(slot);
                    cancels_w.remove(req_id);
                }) {
                    cancels.remove(req_id);
                    let _ = out_tx.send(err_resp(
                        req_id,
                        nav_gen,
                        WireErrorKind::Other,
                        "failed to spawn worker thread",
                    ));
                }
            }
            Request::Stat { path } => {
                let Some(thread_guard) = thread_cap.try_acquire() else {
                    let _ = out_tx.send(err_resp(
                        req_id,
                        nav_gen,
                        WireErrorKind::Other,
                        "peer overloaded",
                    ));
                    continue;
                };
                let fs_w = Arc::clone(&fs);
                let out_w = out_tx.clone();
                let root = config.root_override.clone();
                if !spawn_worker("peer-stat", move || {
                    let _thread_guard = thread_guard;
                    let resp = handle_stat(req_id, nav_gen, &path, &*fs_w, root.as_deref());
                    let _ = out_w.send(resp);
                }) {
                    let _ = out_tx.send(err_resp(
                        req_id,
                        nav_gen,
                        WireErrorKind::Other,
                        "failed to spawn stat worker",
                    ));
                }
            }
            Request::ScanDirSize {
                path,
                progress_interval_ms,
                seed_depth,
            } => {
                let Some(thread_guard) = thread_cap.try_acquire() else {
                    let _ = out_tx.send(err_resp(
                        req_id,
                        nav_gen,
                        WireErrorKind::Other,
                        "peer overloaded: too many concurrent requests",
                    ));
                    continue;
                };
                let cancel = cancels.register(req_id, nav_gen);
                let cancels_w = Arc::clone(&cancels);
                let gate_w = Arc::clone(&gate);
                let fs_w = Arc::clone(&fs);
                let out_w = out_tx.clone();
                let cfg_w = config.clone();
                if !spawn_worker("peer-size", move || {
                    let _thread_guard = thread_guard;
                    let slot = gate_w.acquire(&cancel);
                    if slot.is_none() || cancel.load(Ordering::Acquire) {
                        let _ = out_w.send(ResponseEnvelope {
                            req_id,
                            nav_gen,
                            body: Response::Cancelled,
                        });
                    } else {
                        handle_scan_dir_size(
                            req_id,
                            nav_gen,
                            &path,
                            progress_interval_ms,
                            seed_depth,
                            &*fs_w,
                            &cfg_w,
                            &cancel,
                            &out_w,
                        );
                    }
                    drop(slot);
                    cancels_w.remove(req_id);
                }) {
                    cancels.remove(req_id);
                    let _ = out_tx.send(err_resp(
                        req_id,
                        nav_gen,
                        WireErrorKind::Other,
                        "failed to spawn size worker",
                    ));
                }
            }
            Request::Watch { watch_id, path } => {
                let resp = if watches.len() >= MAX_WATCHES && !watches.contains_key(&watch_id) {
                    err_resp(
                        req_id,
                        nav_gen,
                        WireErrorKind::Other,
                        "maximum active watches per session reached",
                    )
                } else {
                    match resolve_peer_path(&path, config.root_override.as_deref()) {
                        Ok(ResolvedPath::WindowsDriveRoot) => err_resp(
                            req_id,
                            nav_gen,
                            WireErrorKind::Unsupported,
                            "cannot watch virtual Windows drive root",
                        ),
                        Ok(ResolvedPath::Fs(local_dir)) => {
                            let tx = out_tx.clone();
                            match fs.watch_changes(
                                &local_dir,
                                Box::new(move |event| {
                                    let wire_event = map_change_event(event);
                                    let env = ResponseEnvelope {
                                        req_id: 0,
                                        nav_gen: 0,
                                        body: Response::WatchEvent {
                                            watch_id,
                                            event: wire_event,
                                        },
                                    };
                                    if tx.try_send(env).is_err() {
                                        let _ = tx.try_send(ResponseEnvelope {
                                            req_id: 0,
                                            nav_gen: 0,
                                            body: Response::WatchEvent {
                                                watch_id,
                                                event: WireWatchEvent::Rescan,
                                            },
                                        });
                                    }
                                }),
                            ) {
                                Ok(guard) => {
                                    watches.insert(watch_id, guard);
                                    ResponseEnvelope {
                                        req_id,
                                        nav_gen,
                                        body: Response::WatchAck { watch_id },
                                    }
                                }
                                Err(err) => io_err_resp(req_id, nav_gen, &err),
                            }
                        }
                        Err(err) => io_err_resp(req_id, nav_gen, &err),
                    }
                };
                let _ = out_tx.send(resp);
            }
            Request::Unwatch { watch_id } => {
                watches.remove(&watch_id);
                let _ = out_tx.send(ResponseEnvelope {
                    req_id,
                    nav_gen,
                    body: Response::Ok,
                });
            }
            Request::ReadHead { path, len } => {
                if len > MAX_READ_CHUNK as u64 {
                    let _ = out_tx.send(err_resp(
                        req_id,
                        nav_gen,
                        WireErrorKind::TooLarge,
                        format!("ReadHead length exceeds {MAX_READ_CHUNK} byte limit"),
                    ));
                    continue;
                }
                let Some(thread_guard) = thread_cap.try_acquire() else {
                    let _ = out_tx.send(err_resp(
                        req_id,
                        nav_gen,
                        WireErrorKind::Other,
                        "peer overloaded",
                    ));
                    continue;
                };
                let fs_w = Arc::clone(&fs);
                let out_w = out_tx.clone();
                let root = config.root_override.clone();
                if !spawn_worker("peer-read-head", move || {
                    let _thread_guard = thread_guard;
                    let resp = match resolve_peer_path(&path, root.as_deref()) {
                        Ok(ResolvedPath::Fs(local)) => match fs_w.read_head(&local, len) {
                            Ok(bytes) => ResponseEnvelope {
                                req_id,
                                nav_gen,
                                body: Response::Bytes(bytes),
                            },
                            Err(err) => io_err_resp(req_id, nav_gen, &err),
                        },
                        Ok(ResolvedPath::WindowsDriveRoot) => err_resp(
                            req_id,
                            nav_gen,
                            WireErrorKind::InvalidInput,
                            "cannot read drive root as file",
                        ),
                        Err(err) => io_err_resp(req_id, nav_gen, &err),
                    };
                    let _ = out_w.send(resp);
                }) {
                    let _ = out_tx.send(err_resp(
                        req_id,
                        nav_gen,
                        WireErrorKind::Other,
                        "failed to spawn read-head worker",
                    ));
                }
            }
            Request::ReadFile {
                path,
                max_len,
                chunk_size,
            } => {
                let Some(thread_guard) = thread_cap.try_acquire() else {
                    let _ = out_tx.send(err_resp(
                        req_id,
                        nav_gen,
                        WireErrorKind::Other,
                        "peer overloaded",
                    ));
                    continue;
                };
                let cancel = cancels.register(req_id, nav_gen);
                let cancels_w = Arc::clone(&cancels);
                let gate_w = Arc::clone(&gate);
                let out_w = out_tx.clone();
                let cfg_w = config.clone();
                if !spawn_worker("peer-read-file", move || {
                    let _thread_guard = thread_guard;
                    let slot = gate_w.acquire(&cancel);
                    if slot.is_none() || cancel.load(Ordering::Acquire) {
                        let _ = out_w.send(ResponseEnvelope {
                            req_id,
                            nav_gen,
                            body: Response::Cancelled,
                        });
                    } else {
                        handle_read_file(
                            req_id, nav_gen, &path, max_len, chunk_size, &cfg_w, &cancel, &out_w,
                        );
                    }
                    drop(slot);
                    cancels_w.remove(req_id);
                }) {
                    cancels.remove(req_id);
                    let _ = out_tx.send(err_resp(
                        req_id,
                        nav_gen,
                        WireErrorKind::Other,
                        "failed to spawn read-file worker",
                    ));
                }
            }
            Request::WriteFileBegin {
                path,
                overwrite,
                expected_size,
            } => {
                let resp = if uploads.len() >= MAX_UPLOADS {
                    err_resp(
                        req_id,
                        nav_gen,
                        WireErrorKind::Other,
                        "maximum concurrent uploads per session reached",
                    )
                } else {
                    match resolve_peer_path(&path, config.root_override.as_deref()) {
                        Ok(ResolvedPath::Fs(dest)) => {
                            let policy = if overwrite {
                                CollisionPolicy::Overwrite
                            } else {
                                CollisionPolicy::FailIfExists
                            };
                            match SafePartFile::create(dest, policy, expected_size) {
                                Ok(part) => {
                                    let upload_id = next_upload_id;
                                    next_upload_id += 1;
                                    uploads.insert(upload_id, part);
                                    ResponseEnvelope {
                                        req_id,
                                        nav_gen,
                                        body: Response::WriteFileReady { upload_id },
                                    }
                                }
                                Err(err) => io_err_resp(req_id, nav_gen, &err),
                            }
                        }
                        Ok(ResolvedPath::WindowsDriveRoot) => err_resp(
                            req_id,
                            nav_gen,
                            WireErrorKind::InvalidInput,
                            "cannot write to virtual drive root",
                        ),
                        Err(err) => io_err_resp(req_id, nav_gen, &err),
                    }
                };
                let _ = out_tx.send(resp);
            }
            Request::WriteFileChunk {
                upload_id,
                offset,
                data,
            } => {
                let resp = match uploads.get_mut(&upload_id) {
                    Some(part) => match part.write_chunk(offset, &data) {
                        Ok(written) => ResponseEnvelope {
                            req_id,
                            nav_gen,
                            body: Response::WriteFileAck { upload_id, written },
                        },
                        Err(err) => {
                            uploads.remove(&upload_id);
                            io_err_resp(req_id, nav_gen, &err)
                        }
                    },
                    None => err_resp(
                        req_id,
                        nav_gen,
                        WireErrorKind::NotFound,
                        "unknown upload_id",
                    ),
                };
                let _ = out_tx.send(resp);
            }
            Request::WriteFileCommit {
                upload_id,
                expected_sha256,
                modified,
            } => {
                let Some(part) = uploads.remove(&upload_id) else {
                    let _ = out_tx.send(err_resp(
                        req_id,
                        nav_gen,
                        WireErrorKind::NotFound,
                        "unknown upload_id",
                    ));
                    continue;
                };
                // Offload `sync_all()` + atomic placement onto a worker so slow disk flushes
                // never block `Cancel`/`Ping` dispatch on the stdin reader loop.
                let Some(thread_guard) = thread_cap.try_acquire() else {
                    part.abort();
                    let _ = out_tx.send(err_resp(
                        req_id,
                        nav_gen,
                        WireErrorKind::Other,
                        "peer overloaded",
                    ));
                    continue;
                };
                let out_w = out_tx.clone();
                let mtime = modified.and_then(WireTime::to_system_time);
                if !spawn_worker("peer-commit", move || {
                    let _thread_guard = thread_guard;
                    let resp = match part.commit(Some(expected_sha256), mtime) {
                        Ok(done) => ResponseEnvelope {
                            req_id,
                            nav_gen,
                            body: Response::WriteFileCommitted {
                                bytes: done.bytes,
                                sha256: done.sha256,
                            },
                        },
                        Err(err) => {
                            let kind = if err.kind() == io::ErrorKind::InvalidData {
                                WireErrorKind::Integrity
                            } else {
                                WireErrorKind::from_io_kind(err.kind())
                            };
                            err_resp(req_id, nav_gen, kind, err.to_string())
                        }
                    };
                    let _ = out_w.send(resp);
                }) {
                    let _ = out_tx.send(err_resp(
                        req_id,
                        nav_gen,
                        WireErrorKind::Other,
                        "failed to spawn commit worker",
                    ));
                }
            }
            Request::WriteFileAbort { upload_id } => {
                if let Some(part) = uploads.remove(&upload_id) {
                    part.abort();
                }
                let _ = out_tx.send(ResponseEnvelope {
                    req_id,
                    nav_gen,
                    body: Response::Ok,
                });
            }
            Request::Mkdir { path } => {
                let resp = match resolve_peer_path(&path, config.root_override.as_deref()) {
                    Ok(ResolvedPath::Fs(local)) => match std::fs::create_dir(&local) {
                        Ok(()) => ResponseEnvelope {
                            req_id,
                            nav_gen,
                            body: Response::Ok,
                        },
                        Err(err) => io_err_resp(req_id, nav_gen, &err),
                    },
                    Ok(ResolvedPath::WindowsDriveRoot) => err_resp(
                        req_id,
                        nav_gen,
                        WireErrorKind::InvalidInput,
                        "cannot mkdir virtual drive root",
                    ),
                    Err(err) => io_err_resp(req_id, nav_gen, &err),
                };
                let _ = out_tx.send(resp);
            }
            Request::Rename {
                from,
                to,
                overwrite,
            } => {
                let resp = handle_rename(
                    req_id,
                    nav_gen,
                    &from,
                    &to,
                    overwrite,
                    config.root_override.as_deref(),
                );
                let _ = out_tx.send(resp);
            }
            Request::Delete { path, recursive } => {
                // Offload potentially slow recursive deletes onto a worker and register in
                // `CancelRegistry` so `Cancel` / `CancelGeneration` stops cooperative recursion
                // cleanly while `Ping`/`Cancel` stay live on the stdin loop.
                let Some(thread_guard) = thread_cap.try_acquire() else {
                    let _ = out_tx.send(err_resp(
                        req_id,
                        nav_gen,
                        WireErrorKind::Other,
                        "peer overloaded",
                    ));
                    continue;
                };
                let cancel = cancels.register(req_id, nav_gen);
                let cancels_w = Arc::clone(&cancels);
                let out_w = out_tx.clone();
                let root = config.root_override.clone();
                if !spawn_worker("peer-delete", move || {
                    let _thread_guard = thread_guard;
                    let resp =
                        handle_delete(req_id, nav_gen, &path, recursive, root.as_deref(), &cancel);
                    cancels_w.remove(req_id);
                    let _ = out_w.send(resp);
                }) {
                    cancels.remove(req_id);
                    let _ = out_tx.send(err_resp(
                        req_id,
                        nav_gen,
                        WireErrorKind::Other,
                        "failed to spawn delete worker",
                    ));
                }
            }
            Request::SetModified { path, modified } => {
                let resp = match (
                    resolve_peer_path(&path, config.root_override.as_deref()),
                    modified.to_system_time(),
                ) {
                    (Ok(ResolvedPath::Fs(local)), Some(time)) => {
                        match arke_core::fs::set_modified(&local, time) {
                            Ok(()) => ResponseEnvelope {
                                req_id,
                                nav_gen,
                                body: Response::Ok,
                            },
                            Err(err) => io_err_resp(req_id, nav_gen, &err),
                        }
                    }
                    (Ok(ResolvedPath::WindowsDriveRoot), _) => err_resp(
                        req_id,
                        nav_gen,
                        WireErrorKind::InvalidInput,
                        "cannot set modified time on drive root",
                    ),
                    (_, None) => err_resp(
                        req_id,
                        nav_gen,
                        WireErrorKind::InvalidInput,
                        "timestamp out of range",
                    ),
                    (Err(err), _) => io_err_resp(req_id, nav_gen, &err),
                };
                let _ = out_tx.send(resp);
            }
        }
    };

    // Guaranteed teardown on EOF or error: cancel in-flight workers, drop all watches and
    // uncommitted staging files, stop the writer cleanly, and join it.
    writer_stop.store(true, Ordering::Release);
    cancels.cancel_all();
    watches.clear();
    for (_, part) in uploads.drain() {
        part.abort();
    }
    drop(out_tx);
    let _ = writer_handle.join();
    loop_res
}

fn spawn_worker(name: &str, f: impl FnOnce() + Send + 'static) -> bool {
    match std::thread::Builder::new().name(name.to_owned()).spawn(f) {
        Ok(_) => true,
        Err(err) => {
            log::error!("failed to spawn {name}: {err}");
            false
        }
    }
}

fn err_resp(
    req_id: u64,
    nav_gen: u64,
    kind: WireErrorKind,
    message: impl Into<String>,
) -> ResponseEnvelope {
    ResponseEnvelope {
        req_id,
        nav_gen,
        body: Response::Error {
            kind,
            message: message.into(),
        },
    }
}

fn io_err_resp(req_id: u64, nav_gen: u64, err: &io::Error) -> ResponseEnvelope {
    err_resp(
        req_id,
        nav_gen,
        WireErrorKind::from_io_kind(err.kind()),
        err.to_string(),
    )
}

fn map_change_event(event: ChangeEvent) -> WireWatchEvent {
    match event {
        ChangeEvent::Rescan => WireWatchEvent::Rescan,
        ChangeEvent::Changed(changes) if changes.len() > MAX_WATCH_CHANGES_FRAME => {
            WireWatchEvent::Rescan
        }
        ChangeEvent::Changed(changes) => {
            let mut out = Vec::with_capacity(changes.len());
            for change in changes {
                match change {
                    Change::Unknown(path) => {
                        if let Some(name) = path.file_name() {
                            out.push(WireChange::Unknown(name.to_string_lossy().into_owned()));
                        }
                    }
                    Change::Removed(path) => {
                        if let Some(name) = path.file_name() {
                            out.push(WireChange::Removed(name.to_string_lossy().into_owned()));
                        }
                    }
                    Change::Present(_, entry) => {
                        out.push(WireChange::Present(WireEntry::from_entry(&entry)));
                    }
                }
            }
            WireWatchEvent::Changed(out)
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "worker handler streams directory batches with cancellation and optional fault injection"
)]
fn handle_list_dir(
    req_id: u64,
    nav_gen: u64,
    path: &str,
    batch_size: u32,
    max_batch_ms: u32,
    fs: &dyn Fs,
    config: &ServerConfig,
    cancel: &AtomicBool,
    out: &flume::Sender<ResponseEnvelope>,
) {
    let resolved = match resolve_peer_path(path, config.root_override.as_deref()) {
        Ok(r) => r,
        Err(err) => {
            let _ = out.send(io_err_resp(req_id, nav_gen, &err));
            return;
        }
    };
    let batch_limit = (if batch_size == 0 {
        DEFAULT_LIST_BATCH
    } else {
        batch_size
    })
    .clamp(1, 2048) as usize;
    let flush_interval = Duration::from_millis(u64::from(
        if max_batch_ms == 0 {
            DEFAULT_LIST_BATCH_MS
        } else {
            max_batch_ms
        }
        .clamp(10, 500),
    ));

    match resolved {
        ResolvedPath::WindowsDriveRoot => {
            let entries: Vec<WireEntry> = list_windows_drives()
                .iter()
                .map(WireEntry::from_entry)
                .collect();
            let total = entries.len() as u64;
            if !entries.is_empty()
                && out
                    .send(ResponseEnvelope {
                        req_id,
                        nav_gen,
                        body: Response::ListBatch { seq: 0, entries },
                    })
                    .is_err()
            {
                return;
            }
            let _ = out.send(ResponseEnvelope {
                req_id,
                nav_gen,
                body: Response::ListDone { total },
            });
        }
        ResolvedPath::Fs(local_dir) => {
            let iter = match fs.read_dir(&local_dir) {
                Ok(iter) => iter,
                Err(err) => {
                    let _ = out.send(io_err_resp(req_id, nav_gen, &err));
                    return;
                }
            };
            let mut batch: Vec<WireEntry> = Vec::with_capacity(batch_limit.min(256));
            let mut seq: u32 = 0;
            let mut total: u64 = 0;
            let mut last_flush = Instant::now();

            for item in iter {
                if cancel.load(Ordering::Acquire) {
                    let _ = out.send(ResponseEnvelope {
                        req_id,
                        nav_gen,
                        body: Response::Cancelled,
                    });
                    return;
                }
                let Ok(entry) = item else { continue };
                batch.push(WireEntry::from_entry(&entry));
                total += 1;
                if batch.len() >= batch_limit || last_flush.elapsed() >= flush_interval {
                    if let Some(delay) = config.inject_delay
                        && sleep_cancellable(delay, cancel)
                    {
                        let _ = out.send(ResponseEnvelope {
                            req_id,
                            nav_gen,
                            body: Response::Cancelled,
                        });
                        return;
                    }
                    let entries = std::mem::take(&mut batch);
                    if out
                        .send(ResponseEnvelope {
                            req_id,
                            nav_gen,
                            body: Response::ListBatch { seq, entries },
                        })
                        .is_err()
                    {
                        return;
                    }
                    seq = seq.wrapping_add(1);
                    last_flush = Instant::now();
                }
            }
            if cancel.load(Ordering::Acquire) {
                let _ = out.send(ResponseEnvelope {
                    req_id,
                    nav_gen,
                    body: Response::Cancelled,
                });
                return;
            }
            if !batch.is_empty()
                && out
                    .send(ResponseEnvelope {
                        req_id,
                        nav_gen,
                        body: Response::ListBatch {
                            seq,
                            entries: batch,
                        },
                    })
                    .is_err()
            {
                return;
            }
            let _ = out.send(ResponseEnvelope {
                req_id,
                nav_gen,
                body: Response::ListDone { total },
            });
        }
    }
}

fn handle_stat(
    req_id: u64,
    nav_gen: u64,
    path: &str,
    fs: &dyn Fs,
    root_override: Option<&Path>,
) -> ResponseEnvelope {
    // Use `resolve_peer_path_nofollow` so `Stat` on a dangling or external symlink inside `--root`
    // reports the symlink metadata via `symlink_metadata` without following the link target.
    match resolve_peer_path_nofollow(path, root_override) {
        Ok(ResolvedPath::WindowsDriveRoot) => ResponseEnvelope {
            req_id,
            nav_gen,
            body: Response::StatResult(WireEntry {
                name: "/".into(),
                kind: crate::proto::WireEntryKind::Dir,
                size: 0,
                modified: None,
                created: None,
                changed: None,
                attributes: 0,
                mode: 0,
            }),
        },
        Ok(ResolvedPath::Fs(local)) => match fs.stat(&local) {
            Ok(entry) => ResponseEnvelope {
                req_id,
                nav_gen,
                body: Response::StatResult(WireEntry::from_entry(&entry)),
            },
            Err(err) => io_err_resp(req_id, nav_gen, &err),
        },
        Err(err) => io_err_resp(req_id, nav_gen, &err),
    }
}

#[expect(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "worker handler streams folder-size progress, subfolder seeds, and cancellation"
)]
fn handle_scan_dir_size(
    req_id: u64,
    nav_gen: u64,
    path: &str,
    progress_interval_ms: u32,
    seed_depth: u8,
    fs: &dyn Fs,
    config: &ServerConfig,
    cancel: &AtomicBool,
    out: &flume::Sender<ResponseEnvelope>,
) {
    let local_dir = match resolve_peer_path(path, config.root_override.as_deref()) {
        Ok(ResolvedPath::Fs(p)) => p,
        Ok(ResolvedPath::WindowsDriveRoot) => {
            let _ = out.send(err_resp(
                req_id,
                nav_gen,
                WireErrorKind::Unsupported,
                "cannot scan virtual drive root",
            ));
            return;
        }
        Err(err) => {
            let _ = out.send(io_err_resp(req_id, nav_gen, &err));
            return;
        }
    };

    let min_interval = Duration::from_millis(u64::from(
        if progress_interval_ms == 0 {
            DEFAULT_SIZE_PROGRESS_MS
        } else {
            progress_interval_ms
        }
        .clamp(20, 1000),
    ));
    let last_sent = Mutex::new(
        Instant::now()
            .checked_sub(min_interval)
            .unwrap_or_else(Instant::now),
    );
    let dirs_scanned = AtomicU64::new(0);
    let inject_delay = config.inject_delay;

    let on_progress = |bytes: u64| {
        if cancel.load(Ordering::Acquire) {
            return;
        }
        if let Some(delay) = inject_delay
            && sleep_cancellable(delay, cancel)
        {
            return;
        }
        let mut last = last_sent.lock();
        if last.elapsed() >= min_interval {
            *last = Instant::now();
            drop(last);
            let _ = out.send(ResponseEnvelope {
                req_id,
                nav_gen,
                body: Response::DirSizeProgress {
                    bytes,
                    files: 0,
                    dirs_scanned: dirs_scanned.load(Ordering::Relaxed),
                },
            });
        }
    };

    let none_known = |_: &Path, _: Option<SystemTime>| -> Option<DirSize> {
        dirs_scanned.fetch_add(1, Ordering::Relaxed);
        if let Some(delay) = inject_delay {
            let _ = sleep_cancellable(delay, cancel);
        }
        None
    };

    let walk = SizeWalk {
        cancel,
        turn: None,
        known: &none_known,
        progress: Some(&on_progress),
    };

    let root_override = config.root_override.as_deref();
    let result = dir_size_tree_with(fs, &local_dir, usize::from(seed_depth), &walk, &mut |sub| {
        if cancel.load(Ordering::Acquire) {
            return;
        }
        if let Some(url_path) = os_path_to_url(&sub.path, root_override) {
            let _ = out.send(ResponseEnvelope {
                req_id,
                nav_gen,
                body: Response::DirSizeSub {
                    path: url_path,
                    modified: sub.modified.map(WireTime::from_system_time),
                    bytes: sub.size.bytes,
                    files: sub.size.files,
                    partial: sub.size.partial,
                },
            });
        }
    });

    if cancel.load(Ordering::Acquire) {
        let _ = out.send(ResponseEnvelope {
            req_id,
            nav_gen,
            body: Response::Cancelled,
        });
        return;
    }

    match result {
        Some(total) => {
            let _ = out.send(ResponseEnvelope {
                req_id,
                nav_gen,
                body: Response::DirSizeDone {
                    bytes: total.bytes,
                    files: total.files,
                    partial: total.partial,
                },
            });
        }
        None => {
            let _ = out.send(err_resp(
                req_id,
                nav_gen,
                WireErrorKind::Denied,
                "folder could not be read",
            ));
        }
    }
}

fn handle_read_file(
    req_id: u64,
    nav_gen: u64,
    path: &str,
    max_len: u64,
    chunk_size: u32,
    config: &ServerConfig,
    cancel: &AtomicBool,
    out: &flume::Sender<ResponseEnvelope>,
) {
    let local = match resolve_peer_path(path, config.root_override.as_deref()) {
        Ok(ResolvedPath::Fs(p)) => p,
        Ok(ResolvedPath::WindowsDriveRoot) => {
            let _ = out.send(err_resp(
                req_id,
                nav_gen,
                WireErrorKind::InvalidInput,
                "cannot read virtual drive root",
            ));
            return;
        }
        Err(err) => {
            let _ = out.send(io_err_resp(req_id, nav_gen, &err));
            return;
        }
    };
    let mut file = match File::open(&local) {
        Ok(f) => f,
        Err(err) => {
            let _ = out.send(io_err_resp(req_id, nav_gen, &err));
            return;
        }
    };
    if let Ok(meta) = file.metadata()
        && meta.len() > max_len
    {
        let _ = out.send(err_resp(
            req_id,
            nav_gen,
            WireErrorKind::TooLarge,
            "file exceeds maximum permitted length",
        ));
        return;
    }

    let chunk_len = (if chunk_size == 0 {
        DEFAULT_CHUNK_SIZE as usize
    } else {
        chunk_size as usize
    })
    .clamp(4096, MAX_READ_CHUNK);
    let mut buf = vec![0u8; chunk_len];
    let mut offset: u64 = 0;
    let mut hasher = Sha256::new();

    loop {
        if cancel.load(Ordering::Acquire) {
            let _ = out.send(ResponseEnvelope {
                req_id,
                nav_gen,
                body: Response::Cancelled,
            });
            return;
        }
        let n = match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => {
                let _ = out.send(io_err_resp(req_id, nav_gen, &err));
                return;
            }
        };
        if offset.saturating_add(n as u64) > max_len {
            let _ = out.send(err_resp(
                req_id,
                nav_gen,
                WireErrorKind::TooLarge,
                "file grew beyond maximum permitted length",
            ));
            return;
        }
        hasher.update(&buf[..n]);
        if out
            .send(ResponseEnvelope {
                req_id,
                nav_gen,
                body: Response::FileChunk {
                    offset,
                    data: buf[..n].to_vec(),
                },
            })
            .is_err()
        {
            return;
        }
        offset = offset.saturating_add(n as u64);
    }

    let sha256: [u8; 32] = hasher.finalize().into();
    let _ = out.send(ResponseEnvelope {
        req_id,
        nav_gen,
        body: Response::FileDone {
            total_bytes: offset,
            sha256,
        },
    });
}

fn handle_rename(
    req_id: u64,
    nav_gen: u64,
    from: &str,
    to: &str,
    overwrite: bool,
    root_override: Option<&Path>,
) -> ResponseEnvelope {
    let src = match resolve_peer_path_nofollow(from, root_override) {
        Ok(ResolvedPath::Fs(p)) => p,
        Ok(ResolvedPath::WindowsDriveRoot) => {
            return err_resp(
                req_id,
                nav_gen,
                WireErrorKind::InvalidInput,
                "cannot rename virtual drive root",
            );
        }
        Err(err) => return io_err_resp(req_id, nav_gen, &err),
    };
    let dst = match resolve_peer_path(to, root_override) {
        Ok(ResolvedPath::Fs(p)) => p,
        Ok(ResolvedPath::WindowsDriveRoot) => {
            return err_resp(
                req_id,
                nav_gen,
                WireErrorKind::InvalidInput,
                "cannot rename to virtual drive root",
            );
        }
        Err(err) => return io_err_resp(req_id, nav_gen, &err),
    };
    if !overwrite && std::fs::symlink_metadata(&dst).is_ok() {
        return err_resp(
            req_id,
            nav_gen,
            WireErrorKind::Exists,
            "destination already exists",
        );
    }
    match std::fs::rename(&src, &dst) {
        Ok(()) => ResponseEnvelope {
            req_id,
            nav_gen,
            body: Response::Ok,
        },
        Err(err) => io_err_resp(req_id, nav_gen, &err),
    }
}

fn handle_delete(
    req_id: u64,
    nav_gen: u64,
    path: &str,
    recursive: bool,
    root_override: Option<&Path>,
    cancel: &AtomicBool,
) -> ResponseEnvelope {
    // Refuse deleting the root itself (`/`).
    if normalize_url_path(path).is_ok_and(|p| p == "/") {
        return err_resp(
            req_id,
            nav_gen,
            WireErrorKind::Denied,
            "refusing to delete root path",
        );
    }
    let local = match resolve_peer_path_nofollow(path, root_override) {
        Ok(ResolvedPath::Fs(p)) => p,
        Ok(ResolvedPath::WindowsDriveRoot) => {
            return err_resp(
                req_id,
                nav_gen,
                WireErrorKind::Denied,
                "cannot delete virtual drive root",
            );
        }
        Err(err) => return io_err_resp(req_id, nav_gen, &err),
    };
    if crate::path_map::is_physical_root(&local)
        || std::fs::canonicalize(&local).is_ok_and(|c| crate::path_map::is_physical_root(&c))
    {
        return err_resp(
            req_id,
            nav_gen,
            WireErrorKind::Denied,
            "refusing to delete physical filesystem root",
        );
    }
    let meta = match std::fs::symlink_metadata(&local) {
        Ok(m) => m,
        Err(err) => return io_err_resp(req_id, nav_gen, &err),
    };
    let res = if is_windows_dir_reparse(&meta) {
        // Windows directory symlinks & NTFS junctions must be removed with `remove_dir` (which
        // deletes only the reparse point without following its target).
        std::fs::remove_dir(&local)
    } else if meta.is_symlink() || !meta.is_dir() {
        std::fs::remove_file(&local)
    } else if recursive {
        remove_dir_recursive_cancellable(&local, cancel)
    } else {
        std::fs::remove_dir(&local)
    };
    match res {
        Ok(()) => ResponseEnvelope {
            req_id,
            nav_gen,
            body: Response::Ok,
        },
        Err(err) if err.kind() == io::ErrorKind::Interrupted => ResponseEnvelope {
            req_id,
            nav_gen,
            body: Response::Cancelled,
        },
        Err(err) => io_err_resp(req_id, nav_gen, &err),
    }
}

/// Whether `meta` is a Windows directory symlink or NTFS junction (reparse point with dir bit).
#[cfg(windows)]
fn is_windows_dir_reparse(meta: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::FileTypeExt as _;
    meta.file_type().is_symlink_dir() || (meta.is_symlink() && meta.is_dir())
}

#[cfg(not(windows))]
const fn is_windows_dir_reparse(_meta: &std::fs::Metadata) -> bool {
    false
}

/// Cooperatively removes a directory tree without following symlinks or Windows junctions,
/// stopping promptly with `ErrorKind::Interrupted` when `cancel` flips.
///
/// On Unix, traversal uses handle-relative `openat(O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC)` +
/// `fstatat(AT_SYMLINK_NOFOLLOW)` + `unlinkat` so a concurrent directory->symlink swap can never
/// escape `--root`.
#[cfg(unix)]
#[expect(
    clippy::too_many_lines,
    reason = "handle-relative openat/fstatat/unlinkat recursive directory removal preventing symlink-swap TOCTOU escapes"
)]
fn remove_dir_recursive_cancellable(dir: &Path, cancel: &AtomicBool) -> io::Result<()> {
    use std::ffi::{CStr, CString};
    use std::os::unix::ffi::OsStrExt as _;

    struct OwnedFd(libc::c_int);
    impl Drop for OwnedFd {
        fn drop(&mut self) {
            // SAFETY: `self.0` is an owned open file descriptor.
            unsafe {
                libc::close(self.0);
            }
        }
    }

    struct DirStream(*mut libc::DIR);
    impl Drop for DirStream {
        fn drop(&mut self) {
            // SAFETY: `self.0` is a valid non-null `DIR*` from `fdopendir` (closes its fd too).
            unsafe {
                libc::closedir(self.0);
            }
        }
    }

    fn clear_dir_fd(dir_fd: libc::c_int, cancel: &AtomicBool) -> io::Result<()> {
        if cancel.load(Ordering::Acquire) {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
        }
        // SAFETY: duplicate `dir_fd` so `fdopendir` takes ownership of the dup without closing
        // the caller's handle before we unlink children.
        let dup_fd = unsafe { libc::fcntl(dir_fd, libc::F_DUPFD_CLOEXEC, 0) };
        if dup_fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `dup_fd` is an open directory fd.
        let dir_ptr = unsafe { libc::fdopendir(dup_fd) };
        if dir_ptr.is_null() {
            let err = io::Error::last_os_error();
            // SAFETY: `fdopendir` failed, so we still own `dup_fd`.
            unsafe {
                libc::close(dup_fd);
            }
            return Err(err);
        }
        let dir_stream = DirStream(dir_ptr);

        let mut names: Vec<CString> = Vec::new();
        loop {
            if cancel.load(Ordering::Acquire) {
                return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
            }
            // SAFETY: reading directory entries from valid `DIR*`.
            let ent = unsafe { libc::readdir(dir_stream.0) };
            if ent.is_null() {
                break;
            }
            // SAFETY: `ent` is a non-null `dirent` returned by `readdir` on a valid `DIR*`.
            let name_ptr = unsafe { (*ent).d_name.as_ptr() };
            // SAFETY: `d_name` is a NUL-terminated C string inside `dirent`.
            let name_c = unsafe { CStr::from_ptr(name_ptr) };
            let bytes = name_c.to_bytes();
            if bytes == b"." || bytes == b".." {
                continue;
            }
            names.push(name_c.to_owned());
        }
        drop(dir_stream);

        for name in names {
            if cancel.load(Ordering::Acquire) {
                return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
            }
            // SAFETY: `libc::stat` is a plain C POD struct where all-zero is a valid initial state.
            let mut st: libc::stat = unsafe { std::mem::zeroed() };
            // SAFETY: `dir_fd` is open and `name` is NUL-terminated.
            let rc = unsafe {
                libc::fstatat(
                    dir_fd,
                    name.as_ptr(),
                    &raw mut st,
                    libc::AT_SYMLINK_NOFOLLOW,
                )
            };
            if rc != 0 {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::NotFound {
                    continue;
                }
                return Err(err);
            }
            let is_real_dir = (st.st_mode & libc::S_IFMT) == libc::S_IFDIR;
            if is_real_dir {
                // SAFETY: `O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC` guarantees we never follow a
                // symlink even if swapped concurrently after `fstatat`.
                let sub_fd = unsafe {
                    libc::openat(
                        dir_fd,
                        name.as_ptr(),
                        libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                    )
                };
                if sub_fd < 0 {
                    let err = io::Error::last_os_error();
                    if err.kind() == io::ErrorKind::NotFound {
                        continue;
                    }
                    // If concurrently replaced with a symlink/file (`ELOOP`/`ENOTDIR`), unlink as
                    // non-directory entry rather than following it.
                    if matches!(err.raw_os_error(), Some(libc::ELOOP | libc::ENOTDIR)) {
                        // SAFETY: `dir_fd` is open and `name` is NUL-terminated.
                        if unsafe { libc::unlinkat(dir_fd, name.as_ptr(), 0) } != 0 {
                            return Err(io::Error::last_os_error());
                        }
                        continue;
                    }
                    return Err(err);
                }
                let sub_owned = OwnedFd(sub_fd);
                clear_dir_fd(sub_owned.0, cancel)?;
                drop(sub_owned);
                // SAFETY: remove the now-empty real subdirectory relative to `dir_fd`.
                if unsafe { libc::unlinkat(dir_fd, name.as_ptr(), libc::AT_REMOVEDIR) } != 0 {
                    let err = io::Error::last_os_error();
                    if err.kind() != io::ErrorKind::NotFound {
                        return Err(err);
                    }
                }
            } else {
                // SAFETY: unlink file or symlink relative to `dir_fd` without following.
                if unsafe { libc::unlinkat(dir_fd, name.as_ptr(), 0) } != 0 {
                    let err = io::Error::last_os_error();
                    if err.kind() != io::ErrorKind::NotFound {
                        return Err(err);
                    }
                }
            }
        }
        Ok(())
    }

    if cancel.load(Ordering::Acquire) {
        return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
    }
    let dir_c = CString::new(dir.as_os_str().as_bytes())
        .map_err(|_nul| io::Error::new(io::ErrorKind::InvalidInput, "path contains NUL"))?;
    // SAFETY: `O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC` ensures `dir` itself is a real directory.
    let root_fd = unsafe {
        libc::open(
            dir_c.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if root_fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let owned = OwnedFd(root_fd);
    clear_dir_fd(owned.0, cancel)?;
    drop(owned);
    std::fs::remove_dir(dir)
}

#[cfg(not(unix))]
fn remove_dir_recursive_cancellable(dir: &Path, cancel: &AtomicBool) -> io::Result<()> {
    if cancel.load(Ordering::Acquire) {
        return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
    }
    // Verify `dir` itself is a real directory and not a Windows reparse point/junction before
    // opening `read_dir`.
    let dir_meta = std::fs::symlink_metadata(dir)?;
    if is_windows_dir_reparse(&dir_meta) {
        return std::fs::remove_dir(dir);
    }
    if dir_meta.is_symlink() || !dir_meta.is_dir() {
        return std::fs::remove_file(dir);
    }
    let canonical_dir = std::fs::canonicalize(dir)?;
    for entry in std::fs::read_dir(&canonical_dir)? {
        if cancel.load(Ordering::Acquire) {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
        }
        let entry = entry?;
        let child = entry.path();
        let meta = std::fs::symlink_metadata(&child)?;
        if is_windows_dir_reparse(&meta) {
            std::fs::remove_dir(&child)?;
        } else if meta.is_symlink() || !meta.is_dir() {
            std::fs::remove_file(&child)?;
        } else {
            // Re-verify child stays strictly inside `canonical_dir` after canonicalization.
            let canon_child = std::fs::canonicalize(&child)?;
            if !canon_child.starts_with(&canonical_dir) {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "symlink escape detected during recursive delete",
                ));
            }
            remove_dir_recursive_cancellable(&child, cancel)?;
        }
    }
    std::fs::remove_dir(dir)
}

/// Sleeps up to `dur` in short increments, returning `true` immediately if `cancel` flips.
fn sleep_cancellable(dur: Duration, cancel: &AtomicBool) -> bool {
    let deadline = Instant::now() + dur;
    while Instant::now() < deadline {
        if cancel.load(Ordering::Acquire) {
            return true;
        }
        let step = deadline
            .saturating_duration_since(Instant::now())
            .min(Duration::from_millis(10));
        std::thread::sleep(step);
    }
    cancel.load(Ordering::Acquire)
}
