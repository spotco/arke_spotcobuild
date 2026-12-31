// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! Versioned, capability-negotiated, length-prefixed binary wire protocol for `arke-peer`.
//!
//! Wire layout on the SSH `exec` stdio stream:
//! 1. Both sides exchange an 8-byte stream preface ([`STREAM_PREFACE`]) before framing. Any
//!    stray shell banner or command-not-found text fails the handshake immediately instead of
//!    being misinterpreted as a frame length.
//! 2. Subsequent messages are `[u32 little-endian payload_len][payload]` bounded by
//!    [`MAX_FRAME`].
//! 3. Every request and response carries a monotonic `req_id` and Arke's `nav_gen` (navigation
//!    generation), enabling concurrent multiplexed operations and immediate cancellation across
//!    SSH without blocking unrelated panes.

use std::io::{self, Read, Write};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use arke_core::{Entry, EntryKind};

/// Fixed 8-byte preface exchanged at stream start to distinguish peer framing from shell noise.
pub const STREAM_PREFACE: &[u8; 8] = b"ARKEP001";

/// Newest protocol version spoken by this build.
pub const PROTOCOL_VERSION: u32 = 1;

/// Oldest protocol version still accepted by this build.
pub const MIN_PROTOCOL_VERSION: u32 = 1;

/// Maximum encoded payload length of a single frame (4 MiB).
pub const MAX_FRAME: usize = 4 * 1024 * 1024;

/// Default batch size for streaming directory listings.
pub const DEFAULT_LIST_BATCH: u32 = 256;

/// Default maximum flush delay (ms) for partial directory batches.
pub const DEFAULT_LIST_BATCH_MS: u32 = 40;

/// Default progress interval (ms) for remote recursive folder size walks.
pub const DEFAULT_SIZE_PROGRESS_MS: u32 = 80;

/// Default chunk size for streamed file downloads and uploads (256 KiB).
pub const DEFAULT_CHUNK_SIZE: u32 = 256 * 1024;

/// Capability: streamed batched directory listings (`ListDir` -> `ListBatch*` + `ListDone`).
pub const CAP_STREAM_LIST: u64 = 1 << 0;
/// Capability: remote recursive folder size walk (`ScanDirSize`).
pub const CAP_DIR_SIZE: u64 = 1 << 1;
/// Capability: session-scoped directory watches (`Watch` / `Unwatch` / `WatchEvent`).
pub const CAP_WATCH: u64 = 1 << 2;
/// Capability: safe sibling partial-file writes with SHA-256 verification and atomic placement.
pub const CAP_ATOMIC_WRITE: u64 = 1 << 3;
/// Capability: full `Entry` metadata (created/changed/attributes/mode).
pub const CAP_STAT_META: u64 = 1 << 4;
/// Capability: file operations (`Mkdir`, `Rename`, `Delete`, `SetModified`, `ReadHead`, `ReadFile`).
pub const CAP_FILE_OPS: u64 = 1 << 5;
/// Capability: inline non-blocking `Ping`/`Pong` keepalives on the server control loop.
pub const CAP_KEEPALIVE: u64 = 1 << 6;
/// Capability: cooperative cancellation of recursive `Delete` requests.
pub const CAP_CANCEL_DELETE: u64 = 1 << 7;

/// Full set of capabilities supported by this build.
pub const ALL_CAPS: u64 = CAP_STREAM_LIST
    | CAP_DIR_SIZE
    | CAP_WATCH
    | CAP_ATOMIC_WRITE
    | CAP_STAT_META
    | CAP_FILE_OPS
    | CAP_KEEPALIVE
    | CAP_CANCEL_DELETE;

/// Remote operating system reported during `HelloAck`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum PeerOs {
    /// Linux host.
    Linux = 1,
    /// Windows host.
    Windows = 2,
    /// macOS host.
    MacOs = 3,
    /// Other OS.
    Other = 4,
}

impl PeerOs {
    /// Operating system of the currently running binary.
    pub const fn current() -> Self {
        if cfg!(target_os = "linux") {
            Self::Linux
        } else if cfg!(windows) {
            Self::Windows
        } else if cfg!(target_os = "macos") {
            Self::MacOs
        } else {
            Self::Other
        }
    }

    const fn from_u8(v: u8) -> Option<Self> {
        match v {
            1 => Some(Self::Linux),
            2 => Some(Self::Windows),
            3 => Some(Self::MacOs),
            4 => Some(Self::Other),
            _ => None,
        }
    }
}

/// Portable timestamp relative to Unix epoch (supports pre-1970 timestamps via signed seconds).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WireTime {
    /// Whole seconds relative to 1970-01-01T00:00:00Z (negative before epoch).
    pub secs: i64,
    /// Sub-second nanoseconds (`0..1_000_000_000`), always added forward from `secs`.
    pub nanos: u32,
}

impl WireTime {
    /// Converts a [`SystemTime`] into a wire timestamp.
    pub fn from_system_time(time: SystemTime) -> Self {
        match time.duration_since(UNIX_EPOCH) {
            Ok(dur) => Self {
                secs: i64::try_from(dur.as_secs()).unwrap_or(i64::MAX),
                nanos: dur.subsec_nanos(),
            },
            Err(err) => {
                let dur = err.duration();
                let whole = i64::try_from(dur.as_secs()).unwrap_or(i64::MAX);
                let sub = dur.subsec_nanos();
                if sub == 0 {
                    Self {
                        secs: whole.saturating_neg(),
                        nanos: 0,
                    }
                } else {
                    Self {
                        secs: whole.saturating_add(1).saturating_neg(),
                        nanos: 1_000_000_000 - sub,
                    }
                }
            }
        }
    }

    /// Converts back to a [`SystemTime`], returning `None` if out of platform range.
    pub fn to_system_time(self) -> Option<SystemTime> {
        if self.nanos >= 1_000_000_000 {
            return None;
        }
        if self.secs >= 0 {
            UNIX_EPOCH.checked_add(Duration::new(self.secs as u64, self.nanos))
        } else {
            let abs_secs = self.secs.unsigned_abs();
            if self.nanos == 0 {
                UNIX_EPOCH.checked_sub(Duration::from_secs(abs_secs))
            } else {
                let sub_dur = Duration::new(abs_secs.saturating_sub(1), 1_000_000_000 - self.nanos);
                UNIX_EPOCH.checked_sub(sub_dur)
            }
        }
    }
}

/// Wire representation of [`arke_core::EntryKind`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WireEntryKind {
    /// Directory.
    Dir,
    /// Regular file.
    File,
    /// Symlink or junction.
    Link {
        /// Whether the link target is a directory.
        is_dir: bool,
    },
}

impl From<EntryKind> for WireEntryKind {
    fn from(kind: EntryKind) -> Self {
        match kind {
            EntryKind::Dir => Self::Dir,
            EntryKind::File => Self::File,
            EntryKind::Link { is_dir } => Self::Link { is_dir },
        }
    }
}

impl From<WireEntryKind> for EntryKind {
    fn from(kind: WireEntryKind) -> Self {
        match kind {
            WireEntryKind::Dir => Self::Dir,
            WireEntryKind::File => Self::File,
            WireEntryKind::Link { is_dir } => Self::Link { is_dir },
        }
    }
}

/// Wire representation of [`arke_core::Entry`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WireEntry {
    /// Entry file name (leaf name, UTF-8).
    pub name: String,
    /// File, directory, or link.
    pub kind: WireEntryKind,
    /// Size in bytes (0 for directories/links).
    pub size: u64,
    /// Last modified time.
    pub modified: Option<WireTime>,
    /// Creation time.
    pub created: Option<WireTime>,
    /// Last metadata/status change time.
    pub changed: Option<WireTime>,
    /// Windows `FILE_ATTRIBUTE_*` bits (0 on Unix).
    pub attributes: u32,
    /// Unix `st_mode` bits (0 on Windows).
    pub mode: u32,
}

impl WireEntry {
    /// Builds a wire entry from an [`Entry`].
    pub fn from_entry(entry: &Entry) -> Self {
        Self {
            name: entry.name.to_string(),
            kind: WireEntryKind::from(entry.kind),
            size: entry.size,
            modified: entry.modified.map(WireTime::from_system_time),
            created: entry.created.map(WireTime::from_system_time),
            changed: entry.changed.map(WireTime::from_system_time),
            attributes: entry.attributes,
            mode: entry.mode,
        }
    }

    /// Converts into an [`Entry`].
    pub fn into_entry(self) -> Entry {
        let mut entry = Entry::new(
            self.name,
            EntryKind::from(self.kind),
            self.size,
            self.modified.and_then(WireTime::to_system_time),
            self.attributes,
        );
        entry = entry
            .with_created(self.created.and_then(WireTime::to_system_time))
            .with_changed(self.changed.and_then(WireTime::to_system_time))
            .with_mode(self.mode);
        entry
    }
}

/// One change reported by a remote session-scoped directory watch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WireChange {
    /// Something about `name` (leaf name inside the watched directory) changed; client may stat.
    Unknown(String),
    /// `name` was removed or renamed away.
    Removed(String),
    /// `entry` is present with full up-to-date metadata.
    Present(WireEntry),
}

/// Watch event pushed by the peer for a registered `watch_id`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WireWatchEvent {
    /// Specific item changes inside the watched folder.
    Changed(Vec<WireChange>),
    /// Watcher overflowed or lost events; client must relist.
    Rescan,
}

/// Classified remote error kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum WireErrorKind {
    /// Target path does not exist.
    NotFound = 1,
    /// Permission denied.
    Denied = 2,
    /// Target already exists (collision refused).
    Exists = 3,
    /// File exceeds requested limit.
    TooLarge = 4,
    /// Operation cancelled by client.
    Cancelled = 5,
    /// Read-only filesystem.
    ReadOnly = 6,
    /// Unsupported capability or operation.
    Unsupported = 7,
    /// Disk full / out of space.
    NoSpace = 8,
    /// Invalid path or argument.
    InvalidInput = 9,
    /// Integrity/checksum mismatch.
    Integrity = 10,
    /// Generic I/O or server error.
    Other = 11,
}

impl WireErrorKind {
    const fn from_u8(v: u8) -> Option<Self> {
        match v {
            1 => Some(Self::NotFound),
            2 => Some(Self::Denied),
            3 => Some(Self::Exists),
            4 => Some(Self::TooLarge),
            5 => Some(Self::Cancelled),
            6 => Some(Self::ReadOnly),
            7 => Some(Self::Unsupported),
            8 => Some(Self::NoSpace),
            9 => Some(Self::InvalidInput),
            10 => Some(Self::Integrity),
            11 => Some(Self::Other),
            _ => None,
        }
    }

    /// Maps an `io::ErrorKind` to a wire error kind.
    pub const fn from_io_kind(kind: io::ErrorKind) -> Self {
        match kind {
            io::ErrorKind::NotFound => Self::NotFound,
            io::ErrorKind::PermissionDenied => Self::Denied,
            io::ErrorKind::AlreadyExists => Self::Exists,
            io::ErrorKind::Interrupted => Self::Cancelled,
            io::ErrorKind::ReadOnlyFilesystem => Self::ReadOnly,
            io::ErrorKind::Unsupported => Self::Unsupported,
            io::ErrorKind::StorageFull => Self::NoSpace,
            io::ErrorKind::InvalidInput => Self::InvalidInput,
            _ => Self::Other,
        }
    }

    /// Converts back to an `io::ErrorKind`.
    pub const fn to_io_kind(self) -> io::ErrorKind {
        match self {
            Self::NotFound => io::ErrorKind::NotFound,
            Self::Denied => io::ErrorKind::PermissionDenied,
            Self::Exists => io::ErrorKind::AlreadyExists,
            Self::Cancelled => io::ErrorKind::Interrupted,
            Self::ReadOnly => io::ErrorKind::ReadOnlyFilesystem,
            Self::Unsupported => io::ErrorKind::Unsupported,
            Self::NoSpace => io::ErrorKind::StorageFull,
            Self::InvalidInput => io::ErrorKind::InvalidInput,
            Self::TooLarge | Self::Integrity | Self::Other => io::ErrorKind::Other,
        }
    }
}

/// Request envelope sent from Arke client to the remote peer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequestEnvelope {
    /// Monotonic client-assigned request identifier (0 allowed only for notifications).
    pub req_id: u64,
    /// Arke navigation generation associated with this request (0 if not tied to a navigation).
    pub nav_gen: u64,
    /// Request payload.
    pub body: Request,
}

/// Response envelope sent from remote peer to Arke client.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResponseEnvelope {
    /// Request identifier this message answers (0 for unsolicited watch pushes).
    pub req_id: u64,
    /// Navigation generation echoed back from the originating request.
    pub nav_gen: u64,
    /// Response payload.
    pub body: Response,
}

/// Client-to-peer request variants.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    /// Protocol handshake and capability negotiation (must be the first message).
    Hello {
        /// Minimum protocol version accepted by the client.
        min_version: u32,
        /// Maximum protocol version supported by the client.
        max_version: u32,
        /// Capability bitmask offered by the client.
        caps: u64,
        /// Client version string (for diagnostics).
        client_version: String,
    },
    /// Liveness ping.
    Ping {
        /// Caller sequence number echoed in `Pong`.
        seq: u64,
    },
    /// Cancels a single in-flight request by `target_req_id`.
    Cancel {
        /// Request ID to cancel.
        target_req_id: u64,
    },
    /// Cancels all in-flight requests whose `nav_gen` matches `target_nav_gen`.
    CancelGeneration {
        /// Navigation generation to cancel.
        target_nav_gen: u64,
    },
    /// Streams directory entries in bounded batches.
    ListDir {
        /// Normalized remote URL path (e.g. `/home/user` or `/C:/Users`).
        path: String,
        /// Maximum entries per `ListBatch`.
        batch_size: u32,
        /// Maximum milliseconds to buffer before flushing a partial batch.
        max_batch_ms: u32,
    },
    /// Stats a single entry without following a final symlink.
    Stat {
        /// Normalized remote URL path.
        path: String,
    },
    /// Server-side recursive folder size calculation with streaming progress and cancellation.
    ScanDirSize {
        /// Normalized remote URL path.
        path: String,
        /// Minimum interval (ms) between `DirSizeProgress` updates.
        progress_interval_ms: u32,
        /// Depth of subfolder totals to report via `DirSizeSub` (0 disables sub-reports).
        seed_depth: u8,
    },
    /// Registers a non-recursive session-scoped watch on a directory.
    Watch {
        /// Client-assigned watch ID.
        watch_id: u64,
        /// Normalized remote URL path.
        path: String,
    },
    /// Removes a previously registered watch.
    Unwatch {
        /// Watch ID to stop.
        watch_id: u64,
    },
    /// Reads up to `len` bytes from the beginning of a file.
    ReadHead {
        /// Normalized remote URL path.
        path: String,
        /// Maximum bytes to read.
        len: u64,
    },
    /// Streams a file's contents in bounded chunks, finishing with SHA-256 digest.
    ReadFile {
        /// Normalized remote URL path.
        path: String,
        /// Maximum permitted file length (`u64::MAX` for unbounded).
        max_len: u64,
        /// Requested chunk size in bytes.
        chunk_size: u32,
    },
    /// Opens a safe sibling `.arke-part-*` staging file for an atomic upload.
    WriteFileBegin {
        /// Normalized remote URL destination path.
        path: String,
        /// Whether committing may atomically replace an existing file.
        overwrite: bool,
        /// Optional expected total byte length (for upfront validation).
        expected_size: Option<u64>,
    },
    /// Writes one sequential chunk into an open staged upload.
    WriteFileChunk {
        /// Upload ID returned by `WriteFileReady`.
        upload_id: u64,
        /// Byte offset (must match current staged length).
        offset: u64,
        /// Chunk payload.
        data: Vec<u8>,
    },
    /// Syncs, verifies SHA-256, sets optional mtime, and atomically places the staged upload.
    WriteFileCommit {
        /// Upload ID returned by `WriteFileReady`.
        upload_id: u64,
        /// Expected SHA-256 of the entire uploaded file.
        expected_sha256: [u8; 32],
        /// Optional modified timestamp to apply before placement.
        modified: Option<WireTime>,
    },
    /// Aborts and removes a staged upload's `.arke-part-*` file.
    WriteFileAbort {
        /// Upload ID to abort.
        upload_id: u64,
    },
    /// Creates a directory.
    Mkdir {
        /// Normalized remote URL path.
        path: String,
    },
    /// Renames or moves a path on the peer.
    Rename {
        /// Source normalized remote URL path.
        from: String,
        /// Destination normalized remote URL path.
        to: String,
        /// Whether replacing an existing destination is allowed.
        overwrite: bool,
    },
    /// Permanently deletes a file or directory (optionally recursive).
    Delete {
        /// Normalized remote URL path.
        path: String,
        /// Whether to remove non-empty directories recursively.
        recursive: bool,
    },
    /// Updates the modified timestamp of an existing item.
    SetModified {
        /// Normalized remote URL path.
        path: String,
        /// Target modified time.
        modified: WireTime,
    },
}

/// Peer-to-client response and server-push variants.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Response {
    /// Handshake acknowledgement with negotiated version, capabilities, and session identity.
    HelloAck {
        /// Agreed protocol version.
        version: u32,
        /// Intersection of client and peer capabilities.
        caps: u64,
        /// Peer operating system.
        os: PeerOs,
        /// Peer binary version string.
        peer_version: String,
        /// Unique per-process session identifier (changes on reconnect).
        session_id: u64,
        /// Whether the peer's filesystem defaults to case-folding names (true on Windows).
        case_folding_default: bool,
    },
    /// Reply to `Ping`.
    Pong {
        /// Echoed sequence number.
        seq: u64,
    },
    /// Generic success acknowledgement (no payload).
    Ok,
    /// Structured error terminating the request.
    Error {
        /// Classified error kind.
        kind: WireErrorKind,
        /// Human-readable diagnostic message.
        message: String,
    },
    /// Explicit cancellation acknowledgement terminating a streaming or long-running request.
    Cancelled,
    /// One batch of entries from `ListDir`.
    ListBatch {
        /// Batch sequence number (0, 1, 2, ...).
        seq: u32,
        /// Entries in this batch.
        entries: Vec<WireEntry>,
    },
    /// Final frame of `ListDir`.
    ListDone {
        /// Total entries streamed across all batches.
        total: u64,
    },
    /// Result of `Stat`.
    StatResult(WireEntry),
    /// Incremental progress frame during `ScanDirSize`.
    DirSizeProgress {
        /// Cumulative bytes counted so far.
        bytes: u64,
        /// Cumulative files counted so far.
        files: u64,
        /// Number of directories scanned so far.
        dirs_scanned: u64,
    },
    /// Completed subfolder size discovered during `ScanDirSize` (up to `seed_depth`).
    DirSizeSub {
        /// Subfolder normalized remote URL path.
        path: String,
        /// Subfolder modified time as listed by its parent.
        modified: Option<WireTime>,
        /// Total bytes in this subfolder.
        bytes: u64,
        /// Total files in this subfolder.
        files: u64,
        /// Whether some descendant could not be read.
        partial: bool,
    },
    /// Final result of `ScanDirSize`.
    DirSizeDone {
        /// Total recursive bytes.
        bytes: u64,
        /// Total recursive files.
        files: u64,
        /// Whether any subfolder could not be read.
        partial: bool,
    },
    /// Watch registration confirmed.
    WatchAck {
        /// Registered watch ID.
        watch_id: u64,
    },
    /// Unsolicited watch notification pushed by the peer (`req_id == 0`).
    WatchEvent {
        /// Watch ID that fired.
        watch_id: u64,
        /// Event payload.
        event: WireWatchEvent,
    },
    /// Raw byte buffer result (for `ReadHead`).
    Bytes(Vec<u8>),
    /// One chunk of a streamed `ReadFile`.
    FileChunk {
        /// Byte offset of this chunk.
        offset: u64,
        /// Chunk payload.
        data: Vec<u8>,
    },
    /// End of a streamed `ReadFile`, carrying end-to-end SHA-256 verification digest.
    FileDone {
        /// Total bytes streamed.
        total_bytes: u64,
        /// SHA-256 digest of the streamed bytes.
        sha256: [u8; 32],
    },
    /// Upload staging file opened and ready for chunks.
    WriteFileReady {
        /// Server-assigned upload session ID.
        upload_id: u64,
    },
    /// Upload chunk accepted.
    WriteFileAck {
        /// Upload session ID.
        upload_id: u64,
        /// Total bytes written to the staging file so far.
        written: u64,
    },
    /// Upload verified and atomically placed at destination.
    WriteFileCommitted {
        /// Final byte length.
        bytes: u64,
        /// Verified SHA-256 digest.
        sha256: [u8; 32],
    },
}

// ─── Stream framing helpers

/// Writes the 8-byte stream preface and flushes.
pub fn write_preface(w: &mut impl Write) -> io::Result<()> {
    w.write_all(STREAM_PREFACE)?;
    w.flush()
}

/// Reads and verifies the 8-byte stream preface strictly (zero preamble bytes permitted).
pub fn read_preface(r: &mut impl Read) -> io::Result<()> {
    read_preface_scanning(r, 0, None).map(|_| ())
}

/// Maximum number of sanitized preamble lines retained for diagnostics.
const MAX_PREAMBLE_LINES: usize = 32;
/// Maximum raw bytes buffered per preamble status line before truncation.
const MAX_PREAMBLE_LINE_BYTES: usize = 1024;

/// Byte-accurate scanner for [`STREAM_PREFACE`] (`b"ARKEP001"`) on a raw [`Read`] stream.
///
/// Reads **strictly 1 byte at a time** (never over-reading past byte 8 into `HelloAck`'s length
/// prefix) so launcher wrappers such as `sptmp2_network_computers`'s `interactive_ssh.py` can
/// emit Wake-on-LAN / readiness status lines to `stdout` prior to exec'ing `ssh` without
/// corrupting the binary protocol.
///
/// - When `max_preamble_bytes == 0`, behaves identically to strict [`read_preface`].
/// - Rejects NUL (`0x00`) bytes prior to the preface so binary garbage fails immediately.
/// - Sanitizes each completed text line (strips ANSI CSI escapes and ASCII control chars),
///   invokes `on_line` live for UI status updates, and retains up to 32 recent lines for error
///   diagnostics if EOF or limit overflow occurs before `ARKEP001`.
#[expect(
    clippy::too_many_lines,
    reason = "single-pass byte-accurate KMP preamble scanner with EOF diagnostics and limit checks"
)]
pub fn read_preface_scanning(
    r: &mut impl Read,
    max_preamble_bytes: usize,
    mut on_line: Option<&mut dyn FnMut(&str)>,
) -> io::Result<Vec<String>> {
    use std::collections::VecDeque;

    let mut matched: usize = 0;
    let mut preamble_bytes: usize = 0;
    let mut line_buf: Vec<u8> = Vec::new();
    let mut recent: VecDeque<String> = VecDeque::new();

    let flush_line =
        |buf: &mut Vec<u8>, hist: &mut VecDeque<String>, cb: &mut Option<&mut dyn FnMut(&str)>| {
            if buf.is_empty() {
                return;
            }
            let cleaned = sanitize_preamble_line(buf);
            buf.clear();
            if cleaned.is_empty() {
                return;
            }
            if let Some(f) = cb.as_deref_mut() {
                f(&cleaned);
            }
            if hist.len() >= MAX_PREAMBLE_LINES {
                hist.pop_front();
            }
            hist.push_back(cleaned);
        };

    let mut byte = [0u8; 1];
    loop {
        match r.read(&mut byte) {
            Ok(0) => {
                if matched > 0 {
                    for &b in &STREAM_PREFACE[..matched] {
                        if line_buf.len() < MAX_PREAMBLE_LINE_BYTES {
                            line_buf.push(b);
                        }
                    }
                }
                flush_line(&mut line_buf, &mut recent, &mut on_line);
                let tail = recent
                    .iter()
                    .rev()
                    .take(4)
                    .cloned()
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect::<Vec<_>>()
                    .join(" | ");
                let msg = if tail.is_empty() {
                    "unexpected EOF waiting for peer stream preface".to_owned()
                } else {
                    format!("peer exited before handshake: {tail}")
                };
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, msg));
            }
            Ok(_) => {}
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }

        let b = byte[0];
        if b == STREAM_PREFACE[matched] {
            matched += 1;
            if matched == STREAM_PREFACE.len() {
                flush_line(&mut line_buf, &mut recent, &mut on_line);
                return Ok(recent.into_iter().collect());
            }
            continue;
        }

        // Strict mode (`max_preamble_bytes == 0`): fail immediately on first mismatch.
        if max_preamble_bytes == 0 {
            let mut preview = STREAM_PREFACE[..matched].to_vec();
            preview.push(b);
            let text = String::from_utf8_lossy(&preview);
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unexpected peer stream preface: {text:?}"),
            ));
        }

        if b == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "unexpected NUL byte before peer stream preface",
            ));
        }

        // Exact O(1) KMP failure transition: `'A'` does not repeat in `ARKEP001`, so any partial
        // match `STREAM_PREFACE[..matched]` is flushed as preamble text and we transition to
        // state 1 iff `b == b'A'`, else state 0.
        let flushed_len = matched;
        let next_matched = usize::from(b == STREAM_PREFACE[0]);
        let added = flushed_len + usize::from(next_matched == 0);
        preamble_bytes = preamble_bytes.saturating_add(added);
        if preamble_bytes > max_preamble_bytes {
            flush_line(&mut line_buf, &mut recent, &mut on_line);
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "peer stdout preamble exceeded {max_preamble_bytes} bytes without ARKEP001 preface"
                ),
            ));
        }

        for &prev in &STREAM_PREFACE[..flushed_len] {
            if line_buf.len() < MAX_PREAMBLE_LINE_BYTES {
                line_buf.push(prev);
            }
        }
        matched = next_matched;
        if matched == 0 {
            if b == b'\n' {
                flush_line(&mut line_buf, &mut recent, &mut on_line);
            } else if b != b'\r' && line_buf.len() < MAX_PREAMBLE_LINE_BYTES {
                line_buf.push(b);
            }
        }
    }
}

/// Strips ANSI CSI escape sequences and non-printable ASCII control characters from a preamble line.
fn sanitize_preamble_line(raw: &[u8]) -> String {
    let text = String::from_utf8_lossy(raw);
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == 0x1B && bytes.get(i + 1) == Some(&b'[') {
            i += 2;
            while i < bytes.len() && !(0x40..=0x7E).contains(&bytes[i]) {
                i += 1;
            }
            if i < bytes.len() {
                i += 1;
            }
            continue;
        }
        if let Some(ch) = text[i..].chars().next() {
            if !ch.is_control() || ch == '\t' {
                out.push(ch);
            }
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out.trim().to_owned()
}

/// Writes one length-prefixed frame in a single buffer write (rejecting payloads over
/// [`MAX_FRAME`]) so SSH transports emit one packet per frame instead of two.
pub fn write_frame(w: &mut impl Write, payload: &[u8]) -> io::Result<()> {
    if payload.len() > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("peer frame too large: {} bytes", payload.len()),
        ));
    }
    let len = payload.len() as u32;
    let mut buf = Vec::with_capacity(4 + payload.len());
    buf.extend_from_slice(&len.to_le_bytes());
    buf.extend_from_slice(payload);
    w.write_all(&buf)?;
    w.flush()
}

/// Reads one length-prefixed frame (rejecting declared lengths over [`MAX_FRAME`]).
pub fn read_frame(r: &mut impl Read) -> io::Result<Vec<u8>> {
    let mut len_buf = [0u8; 4];
    r.read_exact(&mut len_buf)?;
    let len = u32::from_le_bytes(len_buf) as usize;
    if len > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("peer frame exceeds limit: {len} bytes"),
        ));
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf)?;
    Ok(buf)
}

// ─── Binary codec

struct Writer(Vec<u8>);

impl Writer {
    fn new() -> Self {
        Self(Vec::with_capacity(64))
    }
    fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
    fn bool(&mut self, v: bool) {
        self.u8(u8::from(v));
    }
    fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn u64(&mut self, v: u64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn i64(&mut self, v: i64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn fixed<const N: usize>(&mut self, bytes: &[u8; N]) {
        self.0.extend_from_slice(bytes);
    }
    fn bytes(&mut self, data: &[u8]) {
        self.u32(data.len() as u32);
        self.0.extend_from_slice(data);
    }
    fn str(&mut self, s: &str) {
        self.bytes(s.as_bytes());
    }
    fn opt_u64(&mut self, v: Option<u64>) {
        match v {
            Some(n) => {
                self.u8(1);
                self.u64(n);
            }
            None => self.u8(0),
        }
    }
    fn time(&mut self, t: WireTime) {
        self.i64(t.secs);
        self.u32(t.nanos);
    }
    fn opt_time(&mut self, t: Option<WireTime>) {
        match t {
            Some(t) => {
                self.u8(1);
                self.time(t);
            }
            None => self.u8(0),
        }
    }
    fn entry(&mut self, e: &WireEntry) {
        self.str(&e.name);
        match e.kind {
            WireEntryKind::Dir => self.u8(0),
            WireEntryKind::File => self.u8(1),
            WireEntryKind::Link { is_dir: false } => self.u8(2),
            WireEntryKind::Link { is_dir: true } => self.u8(3),
        }
        self.u64(e.size);
        self.opt_time(e.modified);
        self.opt_time(e.created);
        self.opt_time(e.changed);
        self.u32(e.attributes);
        self.u32(e.mode);
    }
}

struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (head, rest) = self.0.split_first_chunk::<N>()?;
        self.0 = rest;
        Some(*head)
    }
    fn u8(&mut self) -> Option<u8> {
        self.take::<1>().map(|b| b[0])
    }
    fn bool(&mut self) -> Option<bool> {
        match self.u8()? {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }
    fn u32(&mut self) -> Option<u32> {
        self.take().map(u32::from_le_bytes)
    }
    fn u64(&mut self) -> Option<u64> {
        self.take().map(u64::from_le_bytes)
    }
    fn i64(&mut self) -> Option<i64> {
        self.take().map(i64::from_le_bytes)
    }
    fn bytes(&mut self) -> Option<Vec<u8>> {
        let len = self.u32()? as usize;
        let slice = self.0.get(..len)?;
        self.0 = &self.0[len..];
        Some(slice.to_vec())
    }
    fn str(&mut self) -> Option<String> {
        let bytes = self.bytes()?;
        String::from_utf8(bytes).ok()
    }
    fn opt_u64(&mut self) -> Result<Option<u64>, ()> {
        match self.u8().ok_or(())? {
            0 => Ok(None),
            1 => Ok(Some(self.u64().ok_or(())?)),
            _ => Err(()),
        }
    }
    fn time(&mut self) -> Option<WireTime> {
        let secs = self.i64()?;
        let nanos = self.u32()?;
        (nanos < 1_000_000_000).then_some(WireTime { secs, nanos })
    }
    fn opt_time(&mut self) -> Result<Option<WireTime>, ()> {
        match self.u8().ok_or(())? {
            0 => Ok(None),
            1 => Ok(Some(self.time().ok_or(())?)),
            _ => Err(()),
        }
    }
    fn entry(&mut self) -> Option<WireEntry> {
        let name = self.str()?;
        let kind = match self.u8()? {
            0 => WireEntryKind::Dir,
            1 => WireEntryKind::File,
            2 => WireEntryKind::Link { is_dir: false },
            3 => WireEntryKind::Link { is_dir: true },
            _ => return None,
        };
        let size = self.u64()?;
        let modified = self.opt_time().ok()?;
        let created = self.opt_time().ok()?;
        let changed = self.opt_time().ok()?;
        let attributes = self.u32()?;
        let mode = self.u32()?;
        Some(WireEntry {
            name,
            kind,
            size,
            modified,
            created,
            changed,
            attributes,
            mode,
        })
    }
    fn end(&self) -> Option<()> {
        self.0.is_empty().then_some(())
    }
}

/// Minimum encoded bytes of a single `WireEntry` (4-byte len + 1 kind + 8 size + 3*1 opt + 8 attrs/mode).
const MIN_ENTRY_BYTES: usize = 4 + 1 + 8 + 3 + 4 + 4;

impl RequestEnvelope {
    /// Encodes the request envelope into a frame payload.
    #[expect(
        clippy::too_many_lines,
        reason = "flat wire-tag serializer for all request variants"
    )]
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u64(self.req_id);
        w.u64(self.nav_gen);
        match &self.body {
            Request::Hello {
                min_version,
                max_version,
                caps,
                client_version,
            } => {
                w.u8(0);
                w.u32(*min_version);
                w.u32(*max_version);
                w.u64(*caps);
                w.str(client_version);
            }
            Request::Ping { seq } => {
                w.u8(1);
                w.u64(*seq);
            }
            Request::Cancel { target_req_id } => {
                w.u8(2);
                w.u64(*target_req_id);
            }
            Request::CancelGeneration { target_nav_gen } => {
                w.u8(3);
                w.u64(*target_nav_gen);
            }
            Request::ListDir {
                path,
                batch_size,
                max_batch_ms,
            } => {
                w.u8(4);
                w.str(path);
                w.u32(*batch_size);
                w.u32(*max_batch_ms);
            }
            Request::Stat { path } => {
                w.u8(5);
                w.str(path);
            }
            Request::ScanDirSize {
                path,
                progress_interval_ms,
                seed_depth,
            } => {
                w.u8(6);
                w.str(path);
                w.u32(*progress_interval_ms);
                w.u8(*seed_depth);
            }
            Request::Watch { watch_id, path } => {
                w.u8(7);
                w.u64(*watch_id);
                w.str(path);
            }
            Request::Unwatch { watch_id } => {
                w.u8(8);
                w.u64(*watch_id);
            }
            Request::ReadHead { path, len } => {
                w.u8(9);
                w.str(path);
                w.u64(*len);
            }
            Request::ReadFile {
                path,
                max_len,
                chunk_size,
            } => {
                w.u8(10);
                w.str(path);
                w.u64(*max_len);
                w.u32(*chunk_size);
            }
            Request::WriteFileBegin {
                path,
                overwrite,
                expected_size,
            } => {
                w.u8(11);
                w.str(path);
                w.bool(*overwrite);
                w.opt_u64(*expected_size);
            }
            Request::WriteFileChunk {
                upload_id,
                offset,
                data,
            } => {
                w.u8(12);
                w.u64(*upload_id);
                w.u64(*offset);
                w.bytes(data);
            }
            Request::WriteFileCommit {
                upload_id,
                expected_sha256,
                modified,
            } => {
                w.u8(13);
                w.u64(*upload_id);
                w.fixed(expected_sha256);
                w.opt_time(*modified);
            }
            Request::WriteFileAbort { upload_id } => {
                w.u8(14);
                w.u64(*upload_id);
            }
            Request::Mkdir { path } => {
                w.u8(15);
                w.str(path);
            }
            Request::Rename {
                from,
                to,
                overwrite,
            } => {
                w.u8(16);
                w.str(from);
                w.str(to);
                w.bool(*overwrite);
            }
            Request::Delete { path, recursive } => {
                w.u8(17);
                w.str(path);
                w.bool(*recursive);
            }
            Request::SetModified { path, modified } => {
                w.u8(18);
                w.str(path);
                w.time(*modified);
            }
        }
        w.0
    }

    /// Decodes a request envelope from a frame payload.
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let mut r = Reader(bytes);
        let req_id = r.u64()?;
        let nav_gen = r.u64()?;
        let body = match r.u8()? {
            0 => Request::Hello {
                min_version: r.u32()?,
                max_version: r.u32()?,
                caps: r.u64()?,
                client_version: r.str()?,
            },
            1 => Request::Ping { seq: r.u64()? },
            2 => Request::Cancel {
                target_req_id: r.u64()?,
            },
            3 => Request::CancelGeneration {
                target_nav_gen: r.u64()?,
            },
            4 => Request::ListDir {
                path: r.str()?,
                batch_size: r.u32()?,
                max_batch_ms: r.u32()?,
            },
            5 => Request::Stat { path: r.str()? },
            6 => Request::ScanDirSize {
                path: r.str()?,
                progress_interval_ms: r.u32()?,
                seed_depth: r.u8()?,
            },
            7 => Request::Watch {
                watch_id: r.u64()?,
                path: r.str()?,
            },
            8 => Request::Unwatch { watch_id: r.u64()? },
            9 => Request::ReadHead {
                path: r.str()?,
                len: r.u64()?,
            },
            10 => Request::ReadFile {
                path: r.str()?,
                max_len: r.u64()?,
                chunk_size: r.u32()?,
            },
            11 => Request::WriteFileBegin {
                path: r.str()?,
                overwrite: r.bool()?,
                expected_size: r.opt_u64().ok()?,
            },
            12 => Request::WriteFileChunk {
                upload_id: r.u64()?,
                offset: r.u64()?,
                data: r.bytes()?,
            },
            13 => Request::WriteFileCommit {
                upload_id: r.u64()?,
                expected_sha256: r.take::<32>()?,
                modified: r.opt_time().ok()?,
            },
            14 => Request::WriteFileAbort {
                upload_id: r.u64()?,
            },
            15 => Request::Mkdir { path: r.str()? },
            16 => Request::Rename {
                from: r.str()?,
                to: r.str()?,
                overwrite: r.bool()?,
            },
            17 => Request::Delete {
                path: r.str()?,
                recursive: r.bool()?,
            },
            18 => Request::SetModified {
                path: r.str()?,
                modified: r.time()?,
            },
            _ => return None,
        };
        r.end()?;
        Some(Self {
            req_id,
            nav_gen,
            body,
        })
    }
}

impl ResponseEnvelope {
    /// Encodes the response envelope into a frame payload.
    #[expect(
        clippy::too_many_lines,
        reason = "flat wire-tag serializer for all response variants"
    )]
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u64(self.req_id);
        w.u64(self.nav_gen);
        match &self.body {
            Response::HelloAck {
                version,
                caps,
                os,
                peer_version,
                session_id,
                case_folding_default,
            } => {
                w.u8(0);
                w.u32(*version);
                w.u64(*caps);
                w.u8(*os as u8);
                w.str(peer_version);
                w.u64(*session_id);
                w.bool(*case_folding_default);
            }
            Response::Pong { seq } => {
                w.u8(1);
                w.u64(*seq);
            }
            Response::Ok => w.u8(2),
            Response::Error { kind, message } => {
                w.u8(3);
                w.u8(*kind as u8);
                w.str(message);
            }
            Response::Cancelled => w.u8(4),
            Response::ListBatch { seq, entries } => {
                w.u8(5);
                w.u32(*seq);
                w.u32(entries.len() as u32);
                for entry in entries {
                    w.entry(entry);
                }
            }
            Response::ListDone { total } => {
                w.u8(6);
                w.u64(*total);
            }
            Response::StatResult(entry) => {
                w.u8(7);
                w.entry(entry);
            }
            Response::DirSizeProgress {
                bytes,
                files,
                dirs_scanned,
            } => {
                w.u8(8);
                w.u64(*bytes);
                w.u64(*files);
                w.u64(*dirs_scanned);
            }
            Response::DirSizeSub {
                path,
                modified,
                bytes,
                files,
                partial,
            } => {
                w.u8(9);
                w.str(path);
                w.opt_time(*modified);
                w.u64(*bytes);
                w.u64(*files);
                w.bool(*partial);
            }
            Response::DirSizeDone {
                bytes,
                files,
                partial,
            } => {
                w.u8(10);
                w.u64(*bytes);
                w.u64(*files);
                w.bool(*partial);
            }
            Response::WatchAck { watch_id } => {
                w.u8(11);
                w.u64(*watch_id);
            }
            Response::WatchEvent { watch_id, event } => {
                w.u8(12);
                w.u64(*watch_id);
                match event {
                    WireWatchEvent::Rescan => w.u8(0),
                    WireWatchEvent::Changed(changes) => {
                        w.u8(1);
                        w.u32(changes.len() as u32);
                        for change in changes {
                            match change {
                                WireChange::Unknown(name) => {
                                    w.u8(0);
                                    w.str(name);
                                }
                                WireChange::Removed(name) => {
                                    w.u8(1);
                                    w.str(name);
                                }
                                WireChange::Present(entry) => {
                                    w.u8(2);
                                    w.entry(entry);
                                }
                            }
                        }
                    }
                }
            }
            Response::Bytes(data) => {
                w.u8(13);
                w.bytes(data);
            }
            Response::FileChunk { offset, data } => {
                w.u8(14);
                w.u64(*offset);
                w.bytes(data);
            }
            Response::FileDone {
                total_bytes,
                sha256,
            } => {
                w.u8(15);
                w.u64(*total_bytes);
                w.fixed(sha256);
            }
            Response::WriteFileReady { upload_id } => {
                w.u8(16);
                w.u64(*upload_id);
            }
            Response::WriteFileAck { upload_id, written } => {
                w.u8(17);
                w.u64(*upload_id);
                w.u64(*written);
            }
            Response::WriteFileCommitted { bytes, sha256 } => {
                w.u8(18);
                w.u64(*bytes);
                w.fixed(sha256);
            }
        }
        w.0
    }

    /// Decodes a response envelope from a frame payload.
    #[expect(
        clippy::too_many_lines,
        reason = "flat wire-tag parser for all response variants"
    )]
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let mut r = Reader(bytes);
        let req_id = r.u64()?;
        let nav_gen = r.u64()?;
        let body = match r.u8()? {
            0 => Response::HelloAck {
                version: r.u32()?,
                caps: r.u64()?,
                os: PeerOs::from_u8(r.u8()?)?,
                peer_version: r.str()?,
                session_id: r.u64()?,
                case_folding_default: r.bool()?,
            },
            1 => Response::Pong { seq: r.u64()? },
            2 => Response::Ok,
            3 => Response::Error {
                kind: WireErrorKind::from_u8(r.u8()?)?,
                message: r.str()?,
            },
            4 => Response::Cancelled,
            5 => {
                let seq = r.u32()?;
                let count = r.u32()? as usize;
                if count > r.0.len() / MIN_ENTRY_BYTES {
                    return None;
                }
                let mut entries = Vec::with_capacity(count);
                for _ in 0..count {
                    entries.push(r.entry()?);
                }
                Response::ListBatch { seq, entries }
            }
            6 => Response::ListDone { total: r.u64()? },
            7 => Response::StatResult(r.entry()?),
            8 => Response::DirSizeProgress {
                bytes: r.u64()?,
                files: r.u64()?,
                dirs_scanned: r.u64()?,
            },
            9 => Response::DirSizeSub {
                path: r.str()?,
                modified: r.opt_time().ok()?,
                bytes: r.u64()?,
                files: r.u64()?,
                partial: r.bool()?,
            },
            10 => Response::DirSizeDone {
                bytes: r.u64()?,
                files: r.u64()?,
                partial: r.bool()?,
            },
            11 => Response::WatchAck { watch_id: r.u64()? },
            12 => {
                let watch_id = r.u64()?;
                let event = match r.u8()? {
                    0 => WireWatchEvent::Rescan,
                    1 => {
                        let count = r.u32()? as usize;
                        // Minimum encoded change is 1 tag + 4 string len = 5 bytes.
                        if count > r.0.len() / 5 {
                            return None;
                        }
                        let mut changes = Vec::with_capacity(count);
                        for _ in 0..count {
                            let c = match r.u8()? {
                                0 => WireChange::Unknown(r.str()?),
                                1 => WireChange::Removed(r.str()?),
                                2 => WireChange::Present(r.entry()?),
                                _ => return None,
                            };
                            changes.push(c);
                        }
                        WireWatchEvent::Changed(changes)
                    }
                    _ => return None,
                };
                Response::WatchEvent { watch_id, event }
            }
            13 => Response::Bytes(r.bytes()?),
            14 => Response::FileChunk {
                offset: r.u64()?,
                data: r.bytes()?,
            },
            15 => Response::FileDone {
                total_bytes: r.u64()?,
                sha256: r.take::<32>()?,
            },
            16 => Response::WriteFileReady {
                upload_id: r.u64()?,
            },
            17 => Response::WriteFileAck {
                upload_id: r.u64()?,
                written: r.u64()?,
            },
            18 => Response::WriteFileCommitted {
                bytes: r.u64()?,
                sha256: r.take::<32>()?,
            },
            _ => return None,
        };
        r.end()?;
        Some(Self {
            req_id,
            nav_gen,
            body,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "exhaustive round-trip table for every request and response"
    )]
    fn request_and_response_envelopes_round_trip() {
        let now = WireTime {
            secs: 1_750_000_123,
            nanos: 456_789_000,
        };
        let pre_epoch = WireTime {
            secs: -86_400,
            nanos: 500_000_000,
        };
        let entry = WireEntry {
            name: "日本語 report 🚀.txt".into(),
            kind: WireEntryKind::File,
            size: 123_456,
            modified: Some(now),
            created: Some(pre_epoch),
            changed: None,
            attributes: 0x20,
            mode: 0o100644,
        };
        let sha = [0xAB; 32];
        let reqs = [
            Request::Hello {
                min_version: 1,
                max_version: 1,
                caps: ALL_CAPS,
                client_version: "0.15.1".into(),
            },
            Request::Ping { seq: 42 },
            Request::Cancel { target_req_id: 7 },
            Request::CancelGeneration { target_nav_gen: 9 },
            Request::ListDir {
                path: "/C:/Users/spotco/日本語".into(),
                batch_size: 256,
                max_batch_ms: 40,
            },
            Request::Stat {
                path: "/home/spotco/a.txt".into(),
            },
            Request::ScanDirSize {
                path: "/home/spotco".into(),
                progress_interval_ms: 80,
                seed_depth: 2,
            },
            Request::Watch {
                watch_id: 3,
                path: "/tmp".into(),
            },
            Request::Unwatch { watch_id: 3 },
            Request::ReadHead {
                path: "/tmp/a".into(),
                len: 4096,
            },
            Request::ReadFile {
                path: "/tmp/b".into(),
                max_len: u64::MAX,
                chunk_size: DEFAULT_CHUNK_SIZE,
            },
            Request::WriteFileBegin {
                path: "/tmp/c".into(),
                overwrite: false,
                expected_size: Some(99),
            },
            Request::WriteFileChunk {
                upload_id: 1,
                offset: 0,
                data: b"hello".to_vec(),
            },
            Request::WriteFileCommit {
                upload_id: 1,
                expected_sha256: sha,
                modified: Some(now),
            },
            Request::WriteFileAbort { upload_id: 1 },
            Request::Mkdir {
                path: "/tmp/dir".into(),
            },
            Request::Rename {
                from: "/tmp/a".into(),
                to: "/tmp/b".into(),
                overwrite: true,
            },
            Request::Delete {
                path: "/tmp/dir".into(),
                recursive: true,
            },
            Request::SetModified {
                path: "/tmp/b".into(),
                modified: now,
            },
        ];
        for (i, body) in reqs.into_iter().enumerate() {
            let env = RequestEnvelope {
                req_id: i as u64 + 1,
                nav_gen: 10 + i as u64,
                body,
            };
            let decoded = RequestEnvelope::decode(&env.encode()).unwrap();
            assert_eq!(decoded, env);
        }

        let resps = [
            Response::HelloAck {
                version: 1,
                caps: ALL_CAPS,
                os: PeerOs::Linux,
                peer_version: "0.15.1".into(),
                session_id: 999,
                case_folding_default: false,
            },
            Response::Pong { seq: 42 },
            Response::Ok,
            Response::Error {
                kind: WireErrorKind::Denied,
                message: "permission denied".into(),
            },
            Response::Cancelled,
            Response::ListBatch {
                seq: 0,
                entries: vec![entry.clone()],
            },
            Response::ListDone { total: 1 },
            Response::StatResult(entry.clone()),
            Response::DirSizeProgress {
                bytes: 4096,
                files: 3,
                dirs_scanned: 2,
            },
            Response::DirSizeSub {
                path: "/home/sub".into(),
                modified: Some(now),
                bytes: 1024,
                files: 1,
                partial: false,
            },
            Response::DirSizeDone {
                bytes: 4096,
                files: 3,
                partial: true,
            },
            Response::WatchAck { watch_id: 3 },
            Response::WatchEvent {
                watch_id: 3,
                event: WireWatchEvent::Changed(vec![
                    WireChange::Unknown("a.txt".into()),
                    WireChange::Removed("b.txt".into()),
                    WireChange::Present(entry),
                ]),
            },
            Response::WatchEvent {
                watch_id: 3,
                event: WireWatchEvent::Rescan,
            },
            Response::Bytes(b"abc".to_vec()),
            Response::FileChunk {
                offset: 128,
                data: b"xyz".to_vec(),
            },
            Response::FileDone {
                total_bytes: 131,
                sha256: sha,
            },
            Response::WriteFileReady { upload_id: 5 },
            Response::WriteFileAck {
                upload_id: 5,
                written: 5,
            },
            Response::WriteFileCommitted {
                bytes: 5,
                sha256: sha,
            },
        ];
        for (i, body) in resps.into_iter().enumerate() {
            let env = ResponseEnvelope {
                req_id: i as u64,
                nav_gen: 7,
                body,
            };
            let decoded = ResponseEnvelope::decode(&env.encode()).unwrap();
            assert_eq!(decoded, env);
        }
    }

    #[test]
    fn rejects_corrupt_preface_oversized_frames_and_lying_counts() {
        let mut bad_preface = b"bash: arke-peer: command not found".as_slice();
        assert_eq!(
            read_preface(&mut bad_preface).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );

        let oversized = ((MAX_FRAME as u32) + 1).to_le_bytes();
        assert_eq!(
            read_frame(&mut oversized.as_slice()).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );

        // Lying batch entry count
        let mut lie = Vec::new();
        lie.extend_from_slice(&1u64.to_le_bytes()); // req_id
        lie.extend_from_slice(&0u64.to_le_bytes()); // nav_gen
        lie.push(5); // ListBatch
        lie.extend_from_slice(&0u32.to_le_bytes()); // seq
        lie.extend_from_slice(&u32::MAX.to_le_bytes()); // impossible count
        assert_eq!(ResponseEnvelope::decode(&lie), None);
    }

    #[test]
    fn scans_wol_preamble_and_preserves_next_frame_byte() {
        let mut stream = Vec::new();
        stream.extend_from_slice(b"\x1b[32m[2026-12-30] Waking spzeni1 via Wake-on-LAN\x1b[0m\r\n");
        // False-start partial prefix followed immediately by real ARKEP001 + next frame byte.
        stream.extend_from_slice(b"ARKEP00ARKEP001");
        stream.extend_from_slice(b"TAIL_FRAME");

        let mut cursor = io::Cursor::new(stream);
        let mut seen = Vec::new();
        let mut cb = |line: &str| seen.push(line.to_owned());
        let lines = read_preface_scanning(&mut cursor, 4096, Some(&mut cb)).unwrap();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0], "[2026-12-30] Waking spzeni1 via Wake-on-LAN");
        assert_eq!(lines[1], "ARKEP00");
        assert_eq!(seen, lines);

        // Next bytes in the underlying raw reader must be untouched!
        let mut rest = Vec::new();
        cursor.read_to_end(&mut rest).unwrap();
        assert_eq!(rest, b"TAIL_FRAME");

        // Rejects NUL byte before preface.
        let mut bad_nul = b"hello\0ARKEP001".as_slice();
        assert_eq!(
            read_preface_scanning(&mut bad_nul, 4096, None)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );

        // Rejects preamble exceeding limit.
        let mut too_big = b"0123456789ARKEP001".as_slice();
        assert_eq!(
            read_preface_scanning(&mut too_big, 5, None)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );

        // Preserves recent preamble lines in EOF error diagnostics.
        let mut eof_diag = b"[ts] spzeni1 did not become ready\n".as_slice();
        let err = read_preface_scanning(&mut eof_diag, 4096, None).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
        assert!(err.to_string().contains("did not become ready"));
    }
}
