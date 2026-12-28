// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! Streaming recursive subfolder scanner for flattened pane browsing.
//!
//! When a pane enables "Toggle Subfolders", this service walks all descendant directories in the
//! background (breadth-first, with parallel listers on network paths), merges discovered batches
//! off the UI thread with [`SortSpec::merged`], and delivers ready-to-display [`Arc<Vec<Entry>>`]
//! snapshots so the UI stays responsive at all times.
//!
//! Nested entries carry their path relative to `root` in [`Entry::name`] (joined with
//! [`crate::tree::SEP`]), matching `arke_core::tree`: names stay unique across folders, joining
//! `root` with `entry.name` yields the real path for every file operation, and `tree::leaf` /
//! `tree::parent` give the display filename and inline relative parent folder.

use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::entry::{Entry, EntryKind};
use crate::fs::Fs;
use crate::search::RootListing;
use crate::service::Gen;
use crate::sort::SortSpec;

/// Upper bound on flattened subfolder entries kept in one pane to avoid unbounded memory growth
/// on huge trees (e.g., an entire drive root).
pub const MAX_SUBFOLDER_ENTRIES: usize = 200_000;

/// Minimum time between snapshot sends to the UI while a walk is streaming.
const SEND_INTERVAL: Duration = Duration::from_millis(60);

/// Number of newly discovered items that triggers a walker batch flush before `SEND_INTERVAL`.
const BATCH_FLUSH_SIZE: usize = 2_000;

/// Concurrent directory listers used on network paths where each listing waits on a round trip.
const NET_THREADS: usize = 8;

/// Poll interval while waiting for lister responses so cancellation stops promptly.
const CANCEL_POLL: Duration = Duration::from_millis(40);

/// Snapshot of the flattened current-folder + subfolder listing, delivered to the UI.
#[derive(Clone, Debug)]
pub struct SubfolderSnapshot {
    /// Generation of the [`SubfolderService::start`] call this belongs to.
    pub generation: Gen,
    /// Monotonically increasing version within `generation` (for cache/filter invalidation).
    pub version: u64,
    /// Root folder being scanned.
    pub root: PathBuf,
    /// Accumulated entries sorted by `sorted_by` (nested items have relative paths in `name`).
    pub entries: Arc<Vec<Entry>>,
    /// Sort order currently applied to `entries`.
    pub sorted_by: SortSpec,
    /// Relative directory paths (using `tree::SEP`) of hidden folders traversed while
    /// `show_hidden` is enabled, so descendants draw dimmed without mutating `entry.attributes`.
    pub hidden_ancestors: Arc<HashSet<Arc<str>>>,
    /// Number of subdirectories listed so far.
    pub scanned_dirs: u64,
    /// Number of directories or entries that could not be read.
    pub errors: u32,
    /// Whether the background scan is still running.
    pub scanning: bool,
    /// Whether scanning stopped early at the entry limit.
    pub truncated: bool,
}

/// Receives [`SubfolderSnapshot`] updates from the coordinator thread.
pub type SubfolderSink = Arc<dyn Fn(SubfolderSnapshot) + Send + Sync>;

enum Msg {
    Start {
        generation: Gen,
        root: PathBuf,
        show_hidden: bool,
        sort: SortSpec,
        root_items: Option<RootListing>,
    },
    Sort(SortSpec),
    Remove(Vec<PathBuf>),
    Stop,
    Batch {
        generation: Gen,
        entries: Vec<Entry>,
        hidden_dirs: Vec<Arc<str>>,
        dirs: u64,
        errors: u32,
        truncated: bool,
    },
    Done {
        generation: Gen,
        errors: u32,
        truncated: bool,
    },
}

struct Unstarted {
    fs: Arc<dyn Fs>,
    sink: SubfolderSink,
    rx: flume::Receiver<Msg>,
    limit: usize,
}

/// Background streaming subfolder scanner. Dropping it cancels any active scan.
pub struct SubfolderService {
    tx: flume::Sender<Msg>,
    generation: AtomicU64,
    /// Coordinator thread is spawned lazily on the first `start()`, so panes that never toggle
    /// subfolders incur zero thread overhead.
    unstarted: parking_lot::Mutex<Option<Unstarted>>,
}

impl SubfolderService {
    /// Creates an idle scanner backed by `fs`; its background thread starts on first [`Self::start`].
    pub fn new(fs: Arc<dyn Fs>, sink: SubfolderSink) -> Self {
        Self::with_limit(fs, sink, MAX_SUBFOLDER_ENTRIES)
    }

    /// Creates a scanner with a custom entry cap (used by tests to verify truncation).
    pub(crate) fn with_limit(fs: Arc<dyn Fs>, sink: SubfolderSink, limit: usize) -> Self {
        let (tx, rx) = flume::unbounded();
        Self {
            tx,
            generation: AtomicU64::new(0),
            unstarted: parking_lot::Mutex::new(Some(Unstarted {
                fs,
                sink,
                rx,
                limit,
            })),
        }
    }

    fn ensure_started(&self) {
        let Some(Unstarted {
            fs,
            sink,
            rx,
            limit,
        }) = self.unstarted.lock().take()
        else {
            return;
        };
        let tx = self.tx.downgrade();
        let spawned = std::thread::Builder::new()
            .name("subfolders".into())
            .spawn(move || coordinator(&fs, &sink, &rx, &tx, limit));
        if let Err(err) = spawned {
            log::error!("failed to spawn subfolders coordinator thread: {err}");
        }
    }

    fn next_gen(&self) -> Gen {
        self.generation.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// Generation of the most recent `start` or `stop`; older snapshots are stale.
    pub fn current_gen(&self) -> Gen {
        self.generation.load(Ordering::SeqCst)
    }

    /// Starts streaming all entries under `root` in `sort` order.
    ///
    /// When `root_items` is supplied (the pane's already-loaded root listing), those entries seed
    /// the first snapshot immediately without re-reading `root`, and background traversal starts
    /// directly in its subdirectories.
    pub fn start(
        &self,
        root: PathBuf,
        show_hidden: bool,
        sort: SortSpec,
        root_items: Option<RootListing>,
    ) -> Gen {
        self.ensure_started();
        let generation = self.next_gen();
        let _ = self.tx.send(Msg::Start {
            generation,
            root,
            show_hidden,
            sort,
            root_items,
        });
        generation
    }

    /// Changes the sort order of the active scan off the UI thread.
    pub fn set_sort(&self, sort: SortSpec) {
        if self.unstarted.lock().is_some() {
            return;
        }
        let _ = self.tx.send(Msg::Sort(sort));
    }

    /// Immediately removes deleted or moved paths (and any descendants) from the active snapshot.
    pub fn remove_paths(&self, paths: Vec<PathBuf>) {
        if paths.is_empty() || self.unstarted.lock().is_some() {
            return;
        }
        let _ = self.tx.send(Msg::Remove(paths));
    }

    /// Stops any active scan and releases accumulated entries; older snapshots become stale.
    pub fn stop(&self) {
        self.next_gen();
        if self.unstarted.lock().is_some() {
            return;
        }
        let _ = self.tx.send(Msg::Stop);
    }
}

impl Drop for SubfolderService {
    fn drop(&mut self) {
        self.stop();
    }
}

struct Active {
    generation: Gen,
    version: u64,
    root: PathBuf,
    sort: SortSpec,
    entries: Arc<Vec<Entry>>,
    hidden_ancestors: Arc<HashSet<Arc<str>>>,
    scanned_dirs: u64,
    errors: u32,
    scanning: bool,
    truncated: bool,
    cancel: Arc<AtomicBool>,
    dirty: bool,
    last_sent: Option<Instant>,
}

impl Active {
    fn snapshot(&self) -> SubfolderSnapshot {
        SubfolderSnapshot {
            generation: self.generation,
            version: self.version,
            root: self.root.clone(),
            entries: Arc::clone(&self.entries),
            sorted_by: self.sort,
            hidden_ancestors: Arc::clone(&self.hidden_ancestors),
            scanned_dirs: self.scanned_dirs,
            errors: self.errors,
            scanning: self.scanning,
            truncated: self.truncated,
        }
    }
}

impl Drop for Active {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "single coordinator event loop draining batches and emitting throttled snapshots"
)]
fn coordinator(
    fs: &Arc<dyn Fs>,
    sink: &SubfolderSink,
    rx: &flume::Receiver<Msg>,
    self_tx: &flume::WeakSender<Msg>,
    limit: usize,
) {
    let mut active: Option<Active> = None;

    loop {
        let msg = if let Some(a) = active.as_ref().filter(|a| a.dirty) {
            let wait = a.last_sent.map_or(Duration::ZERO, |t| {
                SEND_INTERVAL.saturating_sub(t.elapsed())
            });
            match rx.recv_timeout(wait) {
                Ok(msg) => Some(msg),
                Err(flume::RecvTimeoutError::Timeout) => None,
                Err(flume::RecvTimeoutError::Disconnected) => return,
            }
        } else {
            match rx.recv() {
                Ok(msg) => Some(msg),
                Err(_) => return,
            }
        };

        if let Some(first) = msg {
            let mut pending_batch: Vec<Entry> = Vec::new();
            let mut pending_hidden: Vec<Arc<str>> = Vec::new();
            let mut next = Some(first);

            while let Some(cmd) = next.take() {
                match cmd {
                    Msg::Start {
                        generation,
                        root,
                        show_hidden,
                        sort,
                        root_items,
                    } => {
                        pending_batch.clear();
                        pending_hidden.clear();
                        drop(active.take());
                        let started = start_walk(
                            fs,
                            self_tx,
                            generation,
                            root,
                            show_hidden,
                            sort,
                            root_items,
                            limit,
                        );
                        sink(started.snapshot());
                        active = Some(started);
                    }
                    Msg::Sort(sort) => {
                        if let Some(a) = active.as_mut() {
                            flush_pending(a, &mut pending_batch, &mut pending_hidden);
                            if a.sort != sort {
                                let mut resorted = (*a.entries).clone();
                                sort.sort(&mut resorted);
                                a.sort = sort;
                                a.entries = Arc::new(resorted);
                                a.version += 1;
                                a.dirty = false;
                                a.last_sent = Some(Instant::now());
                                sink(a.snapshot());
                            }
                        }
                    }
                    Msg::Remove(paths) => {
                        if let Some(a) = active.as_mut() {
                            flush_pending(a, &mut pending_batch, &mut pending_hidden);
                            let before = a.entries.len();
                            let kept: Vec<Entry> = a
                                .entries
                                .iter()
                                .filter(|e| {
                                    let full = a.root.join(&*e.name);
                                    !paths.iter().any(|p| crate::path::is_within(&full, p))
                                })
                                .cloned()
                                .collect();
                            if kept.len() != before {
                                a.entries = Arc::new(kept);
                                a.version += 1;
                                a.dirty = false;
                                a.last_sent = Some(Instant::now());
                                sink(a.snapshot());
                            }
                        }
                    }
                    Msg::Stop => {
                        pending_batch.clear();
                        pending_hidden.clear();
                        active = None;
                    }
                    Msg::Batch {
                        generation,
                        entries,
                        hidden_dirs,
                        dirs,
                        errors,
                        truncated,
                    } => {
                        if let Some(a) = active.as_mut().filter(|a| a.generation == generation) {
                            pending_batch.extend(entries);
                            pending_hidden.extend(hidden_dirs);
                            a.scanned_dirs += dirs;
                            a.errors = a.errors.saturating_add(errors);
                            a.truncated |= truncated;
                            a.dirty = true;
                        }
                    }
                    Msg::Done {
                        generation,
                        errors,
                        truncated,
                    } => {
                        if let Some(a) = active.as_mut().filter(|a| a.generation == generation) {
                            flush_pending(a, &mut pending_batch, &mut pending_hidden);
                            a.errors = a.errors.saturating_add(errors);
                            a.truncated |= truncated;
                            a.scanning = false;
                            a.version += 1;
                            a.dirty = false;
                            a.last_sent = Some(Instant::now());
                            sink(a.snapshot());
                        }
                    }
                }
                next = rx.try_recv().ok();
            }

            if let Some(a) = active.as_mut() {
                flush_pending(a, &mut pending_batch, &mut pending_hidden);
            }
        }

        if let Some(a) = active.as_mut()
            && a.dirty
            && a.last_sent.is_none_or(|t| t.elapsed() >= SEND_INTERVAL)
        {
            a.version += 1;
            a.dirty = false;
            a.last_sent = Some(Instant::now());
            sink(a.snapshot());
        }
    }
}

fn flush_pending(
    active: &mut Active,
    pending_batch: &mut Vec<Entry>,
    pending_hidden: &mut Vec<Arc<str>>,
) {
    if !pending_hidden.is_empty() {
        let mut set = (*active.hidden_ancestors).clone();
        set.extend(pending_hidden.drain(..));
        active.hidden_ancestors = Arc::new(set);
    }
    if !pending_batch.is_empty() {
        let fresh = std::mem::take(pending_batch);
        let merged = active.sort.merged(Arc::clone(&active.entries), fresh, 0);
        active.entries = Arc::new(merged);
    }
}

fn start_walk(
    fs: &Arc<dyn Fs>,
    tx: &flume::WeakSender<Msg>,
    generation: Gen,
    root: PathBuf,
    show_hidden: bool,
    sort: SortSpec,
    root_items: Option<RootListing>,
    limit: usize,
) -> Active {
    let cancel = Arc::new(AtomicBool::new(false));
    let skip_snapshots = skips_snapshots(&root);

    let mut initial_entries: Vec<Entry> = Vec::new();
    let mut initial_hidden: HashSet<Arc<str>> = HashSet::new();
    let mut start_dirs: Vec<(PathBuf, bool)> = Vec::new();
    let mut truncated = false;

    if let Some(items) = root_items {
        for entry in items.iter() {
            if entry.concealed(show_hidden) {
                continue;
            }
            if initial_entries.len() >= limit {
                truncated = true;
                break;
            }
            let hidden = entry.dimmed();
            if entry.kind == EntryKind::Dir
                && !(skip_snapshots && crate::index::is_skipped_dir(&entry.sort_key))
            {
                if hidden {
                    initial_hidden.insert(Arc::clone(&entry.name));
                }
                start_dirs.push((PathBuf::from(&*entry.name), hidden));
            }
            initial_entries.push(entry.clone());
        }
        sort.sort(&mut initial_entries);
    } else if limit > 0 {
        start_dirs.push((PathBuf::new(), false));
    } else {
        truncated = true;
    }

    let remaining = limit.saturating_sub(initial_entries.len());
    let scanning = !truncated && !start_dirs.is_empty() && remaining > 0;

    if scanning {
        let fs = Arc::clone(fs);
        let walk_tx = tx.clone();
        let walk_root = root.clone();
        let walk_cancel = Arc::clone(&cancel);
        let spawned = std::thread::Builder::new()
            .name("subfolders-walk".into())
            .spawn(move || {
                walk_subfolders(
                    &fs,
                    &walk_root,
                    show_hidden,
                    skip_snapshots,
                    start_dirs,
                    remaining,
                    generation,
                    &walk_cancel,
                    &walk_tx,
                );
            });
        if let Err(err) = spawned {
            log::error!("failed to spawn subfolders walker thread: {err}");
            if let Some(tx) = tx.upgrade() {
                let _ = tx.send(Msg::Done {
                    generation,
                    errors: 1,
                    truncated: false,
                });
            }
        }
    }

    Active {
        generation,
        version: 1,
        root,
        sort,
        entries: Arc::new(initial_entries),
        hidden_ancestors: Arc::new(initial_hidden),
        scanned_dirs: 0,
        errors: 0,
        scanning,
        truncated,
        cancel,
        dirty: false,
        last_sent: Some(Instant::now()),
    }
}

fn skips_snapshots(root: &Path) -> bool {
    !root
        .components()
        .any(|c| crate::index::is_skipped_dir(&c.as_os_str().to_string_lossy().to_lowercase()))
}

#[expect(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "BFS worker loop with explicit state and throttled batch flushing"
)]
fn walk_subfolders(
    fs: &Arc<dyn Fs>,
    root: &Path,
    show_hidden: bool,
    skip_snapshots: bool,
    start: Vec<(PathBuf, bool)>,
    limit: usize,
    generation: Gen,
    cancel: &Arc<AtomicBool>,
    tx: &flume::WeakSender<Msg>,
) {
    let threads = if crate::fs::is_network_path(root) {
        NET_THREADS
    } else {
        1
    };
    let stop = Arc::new(AtomicBool::new(false));
    let (work_tx, done_rx) = spawn_listers(fs, root, threads, &stop, cancel);

    let mut pending = start.len();
    for item in start {
        let _ = work_tx.send(item);
    }

    let mut batch: Vec<Entry> = Vec::new();
    let mut hidden_dirs: Vec<Arc<str>> = Vec::new();
    let mut dirs_since_flush: u64 = 0;
    let mut errors_since_flush: u32 = 0;
    let mut added: usize = 0;
    let mut truncated = false;
    let mut last_flush = Instant::now();

    let flush = |batch: &mut Vec<Entry>,
                 hidden_dirs: &mut Vec<Arc<str>>,
                 dirs: &mut u64,
                 errors: &mut u32,
                 truncated: bool|
     -> bool {
        if batch.is_empty() && hidden_dirs.is_empty() && *dirs == 0 && *errors == 0 {
            return true;
        }
        let Some(tx) = tx.upgrade() else {
            return false;
        };
        tx.send(Msg::Batch {
            generation,
            entries: std::mem::take(batch),
            hidden_dirs: std::mem::take(hidden_dirs),
            dirs: std::mem::take(dirs),
            errors: std::mem::take(errors),
            truncated,
        })
        .is_ok()
    };

    'walk: while pending > 0 {
        let (rel_dir, ancestor_hidden, listed) = match done_rx.recv_timeout(CANCEL_POLL) {
            Ok(done) => done,
            Err(flume::RecvTimeoutError::Timeout) if !cancel.load(Ordering::Relaxed) => continue,
            Err(_) => break,
        };
        pending -= 1;
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        dirs_since_flush += 1;
        let Some(listed) = listed else {
            errors_since_flush = errors_since_flush.saturating_add(1);
            continue;
        };
        let prefix = if rel_dir.as_os_str().is_empty() {
            String::new()
        } else {
            let mut p = rel_dir.to_string_lossy().into_owned();
            p.push(crate::tree::SEP);
            p
        };
        for item in listed {
            if cancel.load(Ordering::Relaxed) {
                break 'walk;
            }
            let Ok(entry) = item else {
                errors_since_flush = errors_since_flush.saturating_add(1);
                continue;
            };
            if entry.concealed(show_hidden) {
                continue;
            }
            if added >= limit {
                truncated = true;
                break 'walk;
            }
            let entry_hidden = ancestor_hidden || entry.dimmed();
            let rel_entry = if prefix.is_empty() {
                entry
            } else {
                nested_entry(&prefix, &entry)
            };
            if rel_entry.kind == EntryKind::Dir
                && !(skip_snapshots
                    && crate::index::is_skipped_dir(crate::tree::leaf(&rel_entry.sort_key)))
            {
                if entry_hidden {
                    hidden_dirs.push(Arc::clone(&rel_entry.name));
                }
                pending += 1;
                let _ = work_tx.send((PathBuf::from(&*rel_entry.name), entry_hidden));
            }
            batch.push(rel_entry);
            added += 1;
            if batch.len() >= BATCH_FLUSH_SIZE {
                if !flush(
                    &mut batch,
                    &mut hidden_dirs,
                    &mut dirs_since_flush,
                    &mut errors_since_flush,
                    truncated,
                ) {
                    break 'walk;
                }
                last_flush = Instant::now();
            }
        }
        if last_flush.elapsed() >= SEND_INTERVAL {
            if !flush(
                &mut batch,
                &mut hidden_dirs,
                &mut dirs_since_flush,
                &mut errors_since_flush,
                truncated,
            ) {
                break;
            }
            last_flush = Instant::now();
        }
    }

    stop.store(true, Ordering::Relaxed);
    if !cancel.load(Ordering::Relaxed) {
        let _ = flush(
            &mut batch,
            &mut hidden_dirs,
            &mut dirs_since_flush,
            &mut errors_since_flush,
            truncated,
        );
        if let Some(tx) = tx.upgrade() {
            let _ = tx.send(Msg::Done {
                generation,
                errors: errors_since_flush,
                truncated,
            });
        }
    }
}

/// Builds a flattened relative-path [`Entry`] for `entry` inside `prefix` (which already ends
/// with [`crate::tree::SEP`]).
fn nested_entry(prefix: &str, entry: &Entry) -> Entry {
    let rel_name = format!("{prefix}{}", entry.name);
    Entry {
        created: entry.created,
        changed: entry.changed,
        mode: entry.mode,
        ..Entry::new(
            rel_name,
            entry.kind,
            entry.size,
            entry.modified,
            entry.attributes,
        )
    }
}

type ListerJob = (PathBuf, bool);
type ListerResult = (PathBuf, bool, Option<Vec<io::Result<Entry>>>);

fn spawn_listers(
    fs: &Arc<dyn Fs>,
    root: &Path,
    threads: usize,
    stop: &Arc<AtomicBool>,
    cancel: &Arc<AtomicBool>,
) -> (flume::Sender<ListerJob>, flume::Receiver<ListerResult>) {
    let (work_tx, work_rx) = flume::unbounded::<ListerJob>();
    let (done_tx, done_rx) = flume::unbounded::<ListerResult>();
    for _ in 0..threads.max(1) {
        let (work_rx, done_tx) = (work_rx.clone(), done_tx.clone());
        let (fs, root, stop, cancel) = (
            Arc::clone(fs),
            root.to_path_buf(),
            Arc::clone(stop),
            Arc::clone(cancel),
        );
        let spawned = std::thread::Builder::new()
            .name("subfolders-list".into())
            .spawn(move || {
                while let Ok((rel_dir, ancestor_hidden)) = work_rx.recv() {
                    let listed = if stop.load(Ordering::Relaxed) || cancel.load(Ordering::Relaxed) {
                        Some(Vec::new())
                    } else {
                        fs.read_dir(&root.join(&rel_dir))
                            .ok()
                            .map(Iterator::collect)
                    };
                    if done_tx.send((rel_dir, ancestor_hidden, listed)).is_err() {
                        return;
                    }
                }
            });
        if let Err(err) = spawned {
            log::error!("failed to spawn subfolders lister thread: {err}");
        }
    }
    drop((work_rx, done_tx));
    (work_tx, done_rx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::FakeFs;
    use crate::filter::filter_by_query;
    use crate::index_query::{Clock, Query};
    use crate::sort::SortColumn;
    use std::time::UNIX_EPOCH;

    fn file(name: &str, size: u64) -> Entry {
        Entry::new(name, EntryKind::File, size, Some(UNIX_EPOCH), 0)
    }

    fn dir(name: &str) -> Entry {
        Entry::new(name, EntryKind::Dir, 0, Some(UNIX_EPOCH), 0)
    }

    fn rel(parts: &[&str]) -> String {
        parts.join(&crate::tree::SEP.to_string())
    }

    fn wait_done(rx: &flume::Receiver<SubfolderSnapshot>, generation: Gen) -> SubfolderSnapshot {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut last = None;
        while Instant::now() < deadline {
            if let Ok(snap) = rx.recv_timeout(Duration::from_millis(200))
                && snap.generation == generation
            {
                let done = !snap.scanning;
                last = Some(snap);
                if done {
                    return last.unwrap();
                }
            }
        }
        panic!("timed out waiting for subfolder scan completion; last={last:?}");
    }

    #[test]
    fn streams_root_and_nested_entries_sorted_by_leaf_name() {
        let fs = FakeFs::new();
        let root = PathBuf::from(if cfg!(windows) { r"C:\proj" } else { "/proj" });
        let root_items = vec![dir("log"), dir("tmp"), file("readme.md", 10)];
        fs.insert_dir(&root, root_items.clone());
        fs.insert_dir(root.join("log"), vec![file("development.log", 100)]);
        fs.insert_dir(root.join("tmp"), vec![dir("pids"), file("app.txt", 20)]);
        fs.insert_dir(root.join("tmp").join("pids"), vec![file("server.pid", 5)]);

        let (tx, rx) = flume::unbounded();
        let svc = SubfolderService::new(
            Arc::clone(&fs) as Arc<dyn Fs>,
            Arc::new(move |snap| {
                let _ = tx.send(snap);
            }),
        );
        let initial_reads = fs.read_dir_calls();
        let generation = svc.start(root, false, SortSpec::default(), Some(Arc::new(root_items)));
        let done = wait_done(&rx, generation);
        // Root listing was reused (only 3 subfolders read: log, tmp, tmp/pids).
        assert_eq!(fs.read_dir_calls() - initial_reads, 3);
        assert!(!done.truncated);
        assert_eq!(done.errors, 0);

        let names: Vec<String> = done.entries.iter().map(|e| e.name.to_string()).collect();
        // Folders first sorted by leaf (`log`, `pids`, `tmp`), then files sorted by leaf
        // (`app.txt`, `development.log`, `readme.md`, `server.pid`).
        assert_eq!(
            names,
            vec![
                "log".to_owned(),
                rel(&["tmp", "pids"]),
                "tmp".to_owned(),
                rel(&["tmp", "app.txt"]),
                rel(&["log", "development.log"]),
                "readme.md".to_owned(),
                rel(&["tmp", "pids", "server.pid"]),
            ]
        );
    }

    #[test]
    fn skips_symlink_cycles_and_respects_hidden_rules() {
        let fs = FakeFs::new();
        let root = PathBuf::from(if cfg!(windows) { r"C:\cyc" } else { "/cyc" });
        let hidden_dir = Entry::new(".git", EntryKind::Dir, 0, None, 0x2);
        let link_dir = Entry::new("loop", EntryKind::Link { is_dir: true }, 0, None, 0);
        fs.insert_dir(&root, vec![hidden_dir, link_dir, file("top.txt", 1)]);
        fs.insert_dir(root.join(".git"), vec![dir("refs"), file("HEAD", 10)]);
        fs.insert_dir(root.join(".git").join("refs"), vec![file("master", 4)]);
        fs.insert_dir(root.join("loop"), vec![file("never_entered.txt", 1)]);

        let (tx, rx) = flume::unbounded();
        let svc = SubfolderService::new(
            Arc::clone(&fs) as Arc<dyn Fs>,
            Arc::new(move |snap| {
                let _ = tx.send(snap);
            }),
        );

        // show_hidden = false: `.git` is skipped entirely, `loop` link is listed but never entered.
        let gen1 = svc.start(root.clone(), false, SortSpec::default(), None);
        let snap1 = wait_done(&rx, gen1);
        let names1: Vec<&str> = snap1.entries.iter().map(|e| &*e.name).collect();
        assert_eq!(names1, vec!["loop", "top.txt"]);
        assert!(snap1.hidden_ancestors.is_empty());

        // show_hidden = true: `.git` and its descendants are included, and `.git` + `.git/refs`
        // are recorded as hidden ancestors for dimming.
        let gen2 = svc.start(root, true, SortSpec::default(), None);
        let snap2 = wait_done(&rx, gen2);
        assert!(
            snap2
                .entries
                .iter()
                .any(|e| *e.name == rel(&[".git", "HEAD"]))
        );
        assert!(
            snap2
                .entries
                .iter()
                .any(|e| *e.name == rel(&[".git", "refs", "master"]))
        );
        assert!(
            !snap2
                .entries
                .iter()
                .any(|e| e.name.contains("never_entered"))
        );
        assert!(snap2.hidden_ancestors.contains(".git"));
        assert!(
            snap2
                .hidden_ancestors
                .contains(rel(&[".git", "refs"]).as_str())
        );
    }

    #[test]
    fn resort_remove_and_truncation_cap_work_cleanly() {
        let fs = FakeFs::new();
        let root = PathBuf::from(if cfg!(windows) { r"C:\cap" } else { "/cap" });
        fs.insert_dir(&root, vec![dir("a"), file("small.txt", 10)]);
        fs.insert_dir(
            root.join("a"),
            vec![file("big.txt", 500), file("med.txt", 100)],
        );

        let (tx, rx) = flume::unbounded();
        let svc = SubfolderService::with_limit(
            Arc::clone(&fs) as Arc<dyn Fs>,
            Arc::new(move |snap| {
                let _ = tx.send(snap);
            }),
            10,
        );
        let generation = svc.start(root.clone(), false, SortSpec::default(), None);
        let snap = wait_done(&rx, generation);
        assert_eq!(snap.entries.len(), 4);

        // Resort by size descending.
        let by_size = SortSpec {
            column: SortColumn::Size,
            ascending: false,
            mixed: true,
            ..SortSpec::default()
        };
        svc.set_sort(by_size);
        let resorted = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let sizes: Vec<u64> = resorted.entries.iter().map(|e| e.size).collect();
        assert_eq!(sizes, vec![500, 100, 10, 0]);

        // Remove `a` removes both `a` and its children.
        svc.remove_paths(vec![root.join("a")]);
        let after_rm = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let names: Vec<&str> = after_rm.entries.iter().map(|e| &*e.name).collect();
        assert_eq!(names, vec!["small.txt"]);

        // Entry cap marks truncated.
        let (tx2, rx2) = flume::unbounded();
        let capped = SubfolderService::with_limit(
            fs as Arc<dyn Fs>,
            Arc::new(move |snap| {
                let _ = tx2.send(snap);
            }),
            2,
        );
        let gen2 = capped.start(root, false, SortSpec::default(), None);
        let snap2 = wait_done(&rx2, gen2);
        assert!(snap2.truncated);
        assert_eq!(snap2.entries.len(), 2);
    }

    #[test]
    fn leaf_aware_filter_handles_ext_and_path_queries_on_nested_entries() {
        let entries = vec![
            Entry::new(rel(&[".git", "HEAD"]), EntryKind::File, 5, None, 0),
            Entry::new(
                rel(&["log", "development.log"]),
                EntryKind::File,
                50,
                None,
                0,
            ),
            Entry::new(
                rel(&["tmp", "pids", "server.pid"]),
                EntryKind::File,
                5,
                None,
                0,
            ),
        ];
        // `ext:git` must NOT match `.git\HEAD` because the dot is in the ancestor folder name.
        let q_ext = Query::parse("ext:git", Clock::default());
        let res_ext = filter_by_query(&entries, &q_ext, false).unwrap();
        assert!(res_ext.entries.is_empty());

        // `ext:log` matches `log\development.log`.
        let q_log = Query::parse("ext:log", Clock::default());
        let res_log = filter_by_query(&entries, &q_log, false).unwrap();
        assert_eq!(res_log.entries.len(), 1);
        assert_eq!(&*res_log.entries[0].name, rel(&["log", "development.log"]));

        // Plain text matches leaf name only (`tmp` does not match `tmp\pids\server.pid`).
        let q_leaf = Query::parse("tmp", Clock::default());
        let res_leaf = filter_by_query(&entries, &q_leaf, false).unwrap();
        assert!(res_leaf.entries.is_empty());

        // Query with separator matches relative path (`tmp/pids` or `tmp\pids`).
        let q_path = Query::parse("tmp/pids", Clock::default());
        let res_path = filter_by_query(&entries, &q_path, false).unwrap();
        assert_eq!(res_path.entries.len(), 1);
        assert_eq!(
            &*res_path.entries[0].name,
            rel(&["tmp", "pids", "server.pid"])
        );
    }
}
