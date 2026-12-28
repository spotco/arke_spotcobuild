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

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::entry::{Entry, EntryKind};
use crate::fs::Fs;
use crate::model::Delta;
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
    /// Non-collapsing full re-walk: keeps existing entries visible while walking into a staging
    /// buffer, then swaps atomically when the fresh walk finishes.
    Refresh {
        generation: Gen,
        root: PathBuf,
        show_hidden: bool,
        sort: SortSpec,
    },
    /// Incremental root watcher delta applied in-place without collapsing nested rows.
    ApplyRootDelta {
        root: PathBuf,
        show_hidden: bool,
        delta: Delta,
    },
    /// In-place rename of files or folders (rebasing descendant paths when a folder is renamed).
    Rename(Vec<(PathBuf, PathBuf)>),
    /// Targeted non-collapsing refresh of specific directories under `root`.
    RefreshDirs {
        root: PathBuf,
        show_hidden: bool,
        dirs: Vec<PathBuf>,
    },
    /// Completed background direct-root listing from `RefreshDirs` targeting `root`.
    RootRefreshed {
        generation: Gen,
        show_hidden: bool,
        entries: Vec<Entry>,
    },
    /// Completed background subtree walk for one or more relative directories under `root`.
    SubtreeReady {
        generation: Gen,
        rel_dirs: Vec<String>,
        entries: Vec<Entry>,
        hidden_dirs: Vec<Arc<str>>,
        errors: u32,
        truncated: bool,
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

    /// Re-walks `root` and all descendants in the background while keeping the current snapshot's
    /// entries visible until the fresh walk completes, avoiding empty flashes and row collapses.
    pub fn refresh(&self, root: PathBuf, show_hidden: bool, sort: SortSpec) -> Gen {
        self.ensure_started();
        let generation = self.next_gen();
        let _ = self.tx.send(Msg::Refresh {
            generation,
            root,
            show_hidden,
            sort,
        });
        generation
    }

    /// Patches root-level watcher changes into the active snapshot without collapsing nested rows
    /// or dropping nested selection, spawning a background sub-walk for any newly added folders.
    pub fn apply_root_delta(&self, root: PathBuf, show_hidden: bool, delta: Delta) {
        if delta.is_empty() || self.unstarted.lock().is_some() {
            return;
        }
        let _ = self.tx.send(Msg::ApplyRootDelta {
            root,
            show_hidden,
            delta,
        });
    }

    /// Applies completed file or folder renames (and rebases descendants of renamed folders)
    /// directly in the active snapshot without re-walking unaffected folders.
    pub fn apply_renames(&self, renames: Vec<(PathBuf, PathBuf)>) {
        if renames.is_empty() || self.unstarted.lock().is_some() {
            return;
        }
        let _ = self.tx.send(Msg::Rename(renames));
    }

    /// Refreshes one or more directories inside `root` in the background without collapsing
    /// unaffected rows in the active snapshot.
    pub fn refresh_dirs(&self, root: PathBuf, show_hidden: bool, dirs: Vec<PathBuf>) {
        if dirs.is_empty() || self.unstarted.lock().is_some() {
            return;
        }
        let _ = self.tx.send(Msg::RefreshDirs {
            root,
            show_hidden,
            dirs,
        });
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

/// Mutations that arrive while a non-collapsing `Msg::Refresh` walk is populating `Staging`.
/// Each is applied immediately to the live on-screen `Active` entries and recorded here in order
/// so it is replayed onto the swapped listing when `Msg::Done` lands.
enum StagingOp {
    RootDelta {
        show_hidden: bool,
        delta: Delta,
    },
    SubtreeReady {
        rel_dirs: Vec<String>,
        entries: Vec<Entry>,
        hidden_dirs: Vec<Arc<str>>,
        errors: u32,
        truncated: bool,
    },
    Remove(Vec<PathBuf>),
    Rename(Vec<(PathBuf, PathBuf)>),
}

/// Accumulation buffer for a non-collapsing full refresh (`Msg::Refresh`). Existing `Active`
/// entries stay visible until `Done` atomically swaps the refreshed listing in.
#[derive(Default)]
struct Staging {
    entries: Vec<Entry>,
    hidden_ancestors: HashSet<Arc<str>>,
    scanned_dirs: u64,
    errors: u32,
    truncated: bool,
    replay: Vec<StagingOp>,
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
    staging: Option<Staging>,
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
                        let has_seed = root_items.is_some();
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
                        // Avoid flashing an empty list before the first batch/Done arrives when
                        // walking without a root seed.
                        if has_seed || !started.scanning {
                            sink(started.snapshot());
                        }
                        active = Some(started);
                    }
                    Msg::Refresh {
                        generation,
                        root,
                        show_hidden,
                        sort,
                    } => {
                        pending_batch.clear();
                        pending_hidden.clear();
                        let keep = active.take().filter(|a| crate::path::same(&a.root, &root));
                        if let Some(mut prev) = keep {
                            prev.cancel.store(true, Ordering::Relaxed);
                            let cancel = Arc::new(AtomicBool::new(false));
                            if prev.sort != sort {
                                let mut resorted = (*prev.entries).clone();
                                sort.sort(&mut resorted);
                                prev.entries = Arc::new(resorted);
                                prev.sort = sort;
                            }
                            prev.generation = generation;
                            prev.cancel = Arc::clone(&cancel);
                            prev.dirty = false;
                            prev.version += 1;
                            prev.last_sent = Some(Instant::now());
                            if limit == 0 {
                                prev.entries = Arc::new(Vec::new());
                                prev.hidden_ancestors = Arc::new(HashSet::new());
                                prev.scanning = false;
                                prev.truncated = true;
                                prev.staging = None;
                            } else {
                                prev.scanning = true;
                                prev.staging = Some(Staging::default());
                                spawn_walk_thread(
                                    fs,
                                    self_tx,
                                    root,
                                    show_hidden,
                                    vec![(PathBuf::new(), false)],
                                    limit,
                                    generation,
                                    &cancel,
                                );
                            }
                            sink(prev.snapshot());
                            active = Some(prev);
                        } else {
                            let started = start_walk(
                                fs,
                                self_tx,
                                generation,
                                root,
                                show_hidden,
                                sort,
                                None,
                                limit,
                            );
                            if !started.scanning {
                                sink(started.snapshot());
                            }
                            active = Some(started);
                        }
                    }
                    Msg::ApplyRootDelta {
                        root,
                        show_hidden,
                        delta,
                    } => {
                        if let Some(a) = active
                            .as_mut()
                            .filter(|a| crate::path::same(&a.root, &root))
                        {
                            flush_pending(a, &mut pending_batch, &mut pending_hidden);
                            if let Some(staging) = a.staging.as_mut() {
                                staging.replay.push(StagingOp::RootDelta {
                                    show_hidden,
                                    delta: delta.clone(),
                                });
                            }
                            let new_dirs = apply_root_delta_to_active(a, show_hidden, delta, limit);
                            a.version += 1;
                            a.dirty = false;
                            a.last_sent = Some(Instant::now());
                            sink(a.snapshot());
                            if !new_dirs.is_empty() && !a.truncated {
                                let remaining = limit.saturating_sub(a.entries.len());
                                if remaining > 0 {
                                    spawn_subtree_walk(
                                        fs,
                                        self_tx,
                                        a.root.clone(),
                                        show_hidden,
                                        new_dirs,
                                        remaining,
                                        a.generation,
                                        &a.cancel,
                                    );
                                }
                            }
                        }
                    }
                    Msg::Rename(renames) => {
                        if let Some(a) = active.as_mut() {
                            flush_pending(a, &mut pending_batch, &mut pending_hidden);
                            if let Some(staging) = a.staging.as_mut() {
                                staging.replay.push(StagingOp::Rename(renames.clone()));
                            }
                            if apply_renames_to_active(a, &renames) {
                                a.version += 1;
                                a.dirty = false;
                                a.last_sent = Some(Instant::now());
                                sink(a.snapshot());
                            }
                        }
                    }
                    Msg::RefreshDirs {
                        root,
                        show_hidden,
                        dirs,
                    } => {
                        if let Some(a) = active
                            .as_mut()
                            .filter(|a| crate::path::same(&a.root, &root))
                        {
                            flush_pending(a, &mut pending_batch, &mut pending_hidden);
                            let (refresh_root, rel_dirs) = normalize_refresh_dirs(&a.root, &dirs);
                            if refresh_root {
                                spawn_root_refresh(
                                    fs,
                                    self_tx,
                                    a.root.clone(),
                                    show_hidden,
                                    a.generation,
                                    &a.cancel,
                                );
                            }
                            if !rel_dirs.is_empty() {
                                let hidden_set = Arc::clone(&a.hidden_ancestors);
                                let start: Vec<(PathBuf, bool)> = rel_dirs
                                    .into_iter()
                                    .map(|rel| {
                                        let ancestor_hidden = is_hidden_dir(&rel, &hidden_set);
                                        (PathBuf::from(rel), ancestor_hidden)
                                    })
                                    .collect();
                                spawn_subtree_walk(
                                    fs,
                                    self_tx,
                                    a.root.clone(),
                                    show_hidden,
                                    start,
                                    limit,
                                    a.generation,
                                    &a.cancel,
                                );
                            }
                        }
                    }
                    Msg::RootRefreshed {
                        generation,
                        show_hidden,
                        entries,
                    } => {
                        if let Some(a) = active.as_mut().filter(|a| a.generation == generation) {
                            flush_pending(a, &mut pending_batch, &mut pending_hidden);
                            let delta = diff_root_entries(&a.entries, entries);
                            if !delta.is_empty() {
                                if let Some(staging) = a.staging.as_mut() {
                                    staging.replay.push(StagingOp::RootDelta {
                                        show_hidden,
                                        delta: delta.clone(),
                                    });
                                }
                                let new_dirs =
                                    apply_root_delta_to_active(a, show_hidden, delta, limit);
                                a.version += 1;
                                a.dirty = false;
                                a.last_sent = Some(Instant::now());
                                sink(a.snapshot());
                                if !new_dirs.is_empty() && !a.truncated {
                                    let remaining = limit.saturating_sub(a.entries.len());
                                    if remaining > 0 {
                                        spawn_subtree_walk(
                                            fs,
                                            self_tx,
                                            a.root.clone(),
                                            show_hidden,
                                            new_dirs,
                                            remaining,
                                            a.generation,
                                            &a.cancel,
                                        );
                                    }
                                }
                            }
                        }
                    }
                    Msg::SubtreeReady {
                        generation,
                        rel_dirs,
                        entries,
                        hidden_dirs,
                        errors,
                        truncated,
                    } => {
                        if let Some(a) = active.as_mut().filter(|a| a.generation == generation) {
                            flush_pending(a, &mut pending_batch, &mut pending_hidden);
                            if let Some(staging) = a.staging.as_mut() {
                                staging.replay.push(StagingOp::SubtreeReady {
                                    rel_dirs: rel_dirs.clone(),
                                    entries: entries.clone(),
                                    hidden_dirs: hidden_dirs.clone(),
                                    errors,
                                    truncated,
                                });
                            }
                            apply_subtree_ready(
                                a,
                                &rel_dirs,
                                entries,
                                hidden_dirs,
                                errors,
                                truncated,
                                limit,
                            );
                            a.version += 1;
                            a.dirty = false;
                            a.last_sent = Some(Instant::now());
                            sink(a.snapshot());
                        }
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
                            if let Some(staging) = a.staging.as_mut() {
                                staging.replay.push(StagingOp::Remove(paths.clone()));
                            }
                            if remove_paths_from_active(a, &paths) {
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
                            if let Some(staging) = a.staging.as_mut() {
                                staging.entries.extend(entries);
                                staging.hidden_ancestors.extend(hidden_dirs);
                                staging.scanned_dirs += dirs;
                                staging.errors = staging.errors.saturating_add(errors);
                                staging.truncated |= truncated;
                            } else {
                                pending_batch.extend(entries);
                                pending_hidden.extend(hidden_dirs);
                                a.scanned_dirs += dirs;
                                a.errors = a.errors.saturating_add(errors);
                                a.truncated |= truncated;
                                a.dirty = true;
                            }
                        }
                    }
                    Msg::Done {
                        generation,
                        errors,
                        truncated,
                    } => {
                        if let Some(a) = active.as_mut().filter(|a| a.generation == generation) {
                            let mut follow_up_dirs: Vec<(bool, Vec<(PathBuf, bool)>)> = Vec::new();
                            if let Some(mut staging) = a.staging.take() {
                                staging.errors = staging.errors.saturating_add(errors);
                                staging.truncated |= truncated;
                                a.sort.sort(&mut staging.entries);
                                a.entries = Arc::new(staging.entries);
                                a.hidden_ancestors = Arc::new(staging.hidden_ancestors);
                                a.scanned_dirs = staging.scanned_dirs;
                                a.errors = staging.errors;
                                a.truncated = staging.truncated;
                                let replayed_subtrees: HashSet<String> = staging
                                    .replay
                                    .iter()
                                    .flat_map(|op| match op {
                                        StagingOp::SubtreeReady { rel_dirs, .. } => {
                                            rel_dirs.as_slice()
                                        }
                                        _ => &[],
                                    })
                                    .map(|d| rel_key(d))
                                    .collect();
                                for op in staging.replay {
                                    match op {
                                        StagingOp::RootDelta { show_hidden, delta } => {
                                            let new_dirs: Vec<(PathBuf, bool)> =
                                                apply_root_delta_to_active(
                                                    a,
                                                    show_hidden,
                                                    delta,
                                                    limit,
                                                )
                                                .into_iter()
                                                .filter(|(dir, _)| {
                                                    !replayed_subtrees
                                                        .contains(&rel_key(&dir.to_string_lossy()))
                                                })
                                                .collect();
                                            if !new_dirs.is_empty() {
                                                follow_up_dirs.push((show_hidden, new_dirs));
                                            }
                                        }
                                        StagingOp::SubtreeReady {
                                            rel_dirs,
                                            entries,
                                            hidden_dirs,
                                            errors,
                                            truncated,
                                        } => {
                                            apply_subtree_ready(
                                                a,
                                                &rel_dirs,
                                                entries,
                                                hidden_dirs,
                                                errors,
                                                truncated,
                                                limit,
                                            );
                                        }
                                        StagingOp::Remove(paths) => {
                                            remove_paths_from_active(a, &paths);
                                        }
                                        StagingOp::Rename(renames) => {
                                            apply_renames_to_active(a, &renames);
                                        }
                                    }
                                }
                            } else {
                                flush_pending(a, &mut pending_batch, &mut pending_hidden);
                                a.errors = a.errors.saturating_add(errors);
                                a.truncated |= truncated;
                            }
                            a.scanning = false;
                            a.version += 1;
                            a.dirty = false;
                            a.last_sent = Some(Instant::now());
                            sink(a.snapshot());
                            if !a.truncated {
                                for (show_hidden, new_dirs) in follow_up_dirs {
                                    let remaining = limit.saturating_sub(a.entries.len());
                                    if remaining > 0 {
                                        spawn_subtree_walk(
                                            fs,
                                            self_tx,
                                            a.root.clone(),
                                            show_hidden,
                                            new_dirs,
                                            remaining,
                                            a.generation,
                                            &a.cancel,
                                        );
                                    }
                                }
                            }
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
        spawn_walk_thread(
            fs,
            tx,
            root.clone(),
            show_hidden,
            start_dirs,
            remaining,
            generation,
            &cancel,
        );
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
        staging: None,
    }
}

fn spawn_walk_thread(
    fs: &Arc<dyn Fs>,
    tx: &flume::WeakSender<Msg>,
    root: PathBuf,
    show_hidden: bool,
    start_dirs: Vec<(PathBuf, bool)>,
    remaining: usize,
    generation: Gen,
    cancel: &Arc<AtomicBool>,
) {
    let skip_snapshots = skips_snapshots(&root);
    let fs = Arc::clone(fs);
    let walk_tx = tx.clone();
    let walk_cancel = Arc::clone(cancel);
    let spawned = std::thread::Builder::new()
        .name("subfolders-walk".into())
        .spawn(move || {
            walk_subfolders(
                &fs,
                &root,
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

/// Normalizes a relative path (already using `tree::SEP`) into a case-folded comparison key on
/// Windows or an exact key elsewhere.
fn rel_key(rel: &str) -> String {
    if cfg!(windows) {
        rel.to_lowercase()
    } else {
        rel.to_owned()
    }
}

/// Top-level segment of a relative path (everything before the first `tree::SEP`).
fn top_segment(rel: &str) -> &str {
    rel.split(crate::tree::SEP).next().unwrap_or(rel)
}

/// Extracts the relative path of `path` under `root` (joined with `tree::SEP`). Returns
/// `Some("")` when `path` is `root`, `Some("a\\b")` when strictly inside `root`, or `None`
/// when outside `root`.
fn relative_to_root(root: &Path, path: &Path) -> Option<String> {
    let root_key = crate::path::key(root);
    let path_key = crate::path::key(path);
    if !crate::path::key_within(&path_key, &root_key) {
        return None;
    }
    if root_key == path_key {
        return Some(String::new());
    }
    let root_comps = root.components().count();
    let mut parts: Vec<String> = Vec::new();
    for comp in path.components().skip(root_comps) {
        if let std::path::Component::Normal(seg) = comp {
            parts.push(seg.to_string_lossy().into_owned());
        }
    }
    if parts.is_empty() {
        // Fallback when path spellings differ (e.g. `\\?\` prefix or trailing slash).
        let stripped = path_key
            .strip_prefix(&root_key)
            .unwrap_or("")
            .trim_start_matches(crate::tree::SEP);
        return Some(stripped.to_owned());
    }
    Some(parts.join(&crate::tree::SEP.to_string()))
}

/// Returns whether `rel` or any of its ancestor directories is present in `keys`.
fn matches_or_descends_from(rel: &str, keys: &HashSet<String>) -> bool {
    if keys.contains(&rel_key(rel)) {
        return true;
    }
    for (sep_idx, _) in rel.match_indices(crate::tree::SEP) {
        if keys.contains(&rel_key(&rel[..sep_idx])) {
            return true;
        }
    }
    false
}

/// Returns whether `rel` is strictly inside (a descendant of) any directory in `keys`.
fn strictly_inside_any(rel: &str, keys: &HashSet<String>) -> bool {
    for (sep_idx, _) in rel.match_indices(crate::tree::SEP) {
        if keys.contains(&rel_key(&rel[..sep_idx])) {
            return true;
        }
    }
    false
}

/// Removes `paths` (and their descendants) from `active` (and `staging` if running) in
/// O(entries × depth + paths) time using a `HashSet` of normalized relative keys.
fn remove_paths_from_active(active: &mut Active, paths: &[PathBuf]) -> bool {
    let root_key = crate::path::key(&active.root);
    let mut root_removed = false;
    let mut removed_keys: HashSet<String> = HashSet::new();
    for p in paths {
        let p_key = crate::path::key(p);
        if crate::path::key_within(&root_key, &p_key) {
            root_removed = true;
            break;
        }
        if let Some(rel) = relative_to_root(&active.root, p)
            && !rel.is_empty()
        {
            removed_keys.insert(rel_key(&rel));
        }
    }
    if !root_removed && removed_keys.is_empty() {
        return false;
    }
    let before = active.entries.len();
    if root_removed {
        if before == 0 {
            return false;
        }
        active.entries = Arc::new(Vec::new());
        active.hidden_ancestors = Arc::new(HashSet::new());
        return true;
    }
    let kept: Vec<Entry> = active
        .entries
        .iter()
        .filter(|e| !matches_or_descends_from(&e.name, &removed_keys))
        .cloned()
        .collect();
    let changed = kept.len() != before;
    if changed {
        active.entries = Arc::new(kept);
        let hidden: HashSet<Arc<str>> = active
            .hidden_ancestors
            .iter()
            .filter(|h| !matches_or_descends_from(h, &removed_keys))
            .cloned()
            .collect();
        active.hidden_ancestors = Arc::new(hidden);
    }
    changed
}

/// Applies a root-level `Delta` to `active` in place without collapsing existing nested rows.
/// Returns newly added root directories that should be scanned in the background.
fn apply_root_delta_to_active(
    active: &mut Active,
    show_hidden: bool,
    delta: Delta,
    limit: usize,
) -> Vec<(PathBuf, bool)> {
    let skip_snapshots = skips_snapshots(&active.root);
    let mut removed_keys: HashSet<String> = delta.removed.iter().map(|n| rel_key(n)).collect();
    let mut visible_upserts: Vec<Entry> = Vec::with_capacity(delta.upserts.len());
    for entry in delta.upserts {
        if entry.concealed(show_hidden) {
            removed_keys.insert(rel_key(&entry.name));
        } else {
            visible_upserts.push(entry);
        }
    }
    let old_shown: HashMap<String, Arc<str>> = active
        .entries
        .iter()
        .filter(|e| !e.name.contains(crate::tree::SEP))
        .filter_map(|e| e.shown.as_ref().map(|s| (rel_key(&e.name), Arc::clone(s))))
        .collect();
    for entry in &mut visible_upserts {
        if entry.shown.is_none()
            && let Some(shown) = old_shown.get(&rel_key(&entry.name))
        {
            *entry = entry.with_shown(Some(Arc::clone(shown)));
        }
    }
    let upsert_keys: HashSet<String> = visible_upserts.iter().map(|e| rel_key(&e.name)).collect();
    let existing_dir_keys: HashSet<String> = active
        .entries
        .iter()
        .filter(|e| e.kind == EntryKind::Dir && !e.name.contains(crate::tree::SEP))
        .map(|e| rel_key(&e.name))
        .collect();

    let kept: Vec<Entry> = active
        .entries
        .iter()
        .filter(|e| {
            let top = top_segment(&e.name);
            let top_k = rel_key(top);
            if removed_keys.contains(&top_k) {
                return false;
            }
            if !e.name.contains(crate::tree::SEP) && upsert_keys.contains(&top_k) {
                return false;
            }
            true
        })
        .cloned()
        .collect();

    let mut hidden: HashSet<Arc<str>> = active
        .hidden_ancestors
        .iter()
        .filter(|h| !removed_keys.contains(&rel_key(top_segment(h))))
        .cloned()
        .collect();

    let mut new_dirs: Vec<(PathBuf, bool)> = Vec::new();
    for entry in &visible_upserts {
        if entry.kind == EntryKind::Dir {
            let is_hidden = entry.dimmed();
            if is_hidden {
                hidden.insert(Arc::clone(&entry.name));
            } else {
                hidden.remove(&entry.name);
            }
            let k = rel_key(&entry.name);
            let skipped = skip_snapshots && crate::index::is_skipped_dir(&entry.sort_key);
            if !existing_dir_keys.contains(&k) && !skipped {
                new_dirs.push((PathBuf::from(&*entry.name), is_hidden));
            }
        }
    }

    let room = limit.saturating_sub(kept.len());
    if visible_upserts.len() > room {
        visible_upserts.truncate(room);
        active.truncated = true;
    }
    let merged = if visible_upserts.is_empty() {
        kept
    } else {
        active.sort.merged(Arc::new(kept), visible_upserts, 0)
    };
    active.entries = Arc::new(merged);
    active.hidden_ancestors = Arc::new(hidden);
    new_dirs
}

/// Diffs a fresh root directory listing against the existing root-level entries in `entries`,
/// producing a `Delta` suitable for [`apply_root_delta_to_active`] while preserving localized
/// `shown` display names.
fn diff_root_entries(existing: &[Entry], fresh: Vec<Entry>) -> Delta {
    let mut old_root: HashMap<String, &Entry> = HashMap::new();
    for e in existing {
        if !e.name.contains(crate::tree::SEP) {
            old_root.insert(rel_key(&e.name), e);
        }
    }
    let mut fresh_keys: HashSet<String> = HashSet::with_capacity(fresh.len());
    let mut upserts: Vec<Entry> = Vec::new();
    for mut e in fresh {
        let k = rel_key(&e.name);
        fresh_keys.insert(k.clone());
        if let Some(old) = old_root.get(&k) {
            if e.shown.is_none() && old.shown.is_some() {
                e = e.with_shown(old.shown.clone());
            }
            let unchanged = old.name == e.name
                && old.kind == e.kind
                && old.size == e.size
                && old.modified == e.modified
                && old.attributes == e.attributes;
            if !unchanged {
                upserts.push(e);
            }
        } else {
            upserts.push(e);
        }
    }
    let removed: Vec<Arc<str>> = old_root
        .into_iter()
        .filter(|(k, _)| !fresh_keys.contains(k))
        .map(|(_, e)| Arc::clone(&e.name))
        .collect();
    Delta { upserts, removed }
}

enum RenameMatch {
    Unchanged,
    Renamed(String),
    Removed,
}

fn match_rename(rel: &str, map: &HashMap<String, Option<String>>) -> RenameMatch {
    let k = rel_key(rel);
    if let Some(target) = map.get(&k) {
        return match target {
            Some(new_rel) => RenameMatch::Renamed(new_rel.clone()),
            None => RenameMatch::Removed,
        };
    }
    for (sep_idx, _) in rel.match_indices(crate::tree::SEP) {
        let prefix_key = rel_key(&rel[..sep_idx]);
        if let Some(target) = map.get(&prefix_key) {
            return match target {
                Some(new_prefix) => {
                    RenameMatch::Renamed(format!("{new_prefix}{}", &rel[sep_idx..]))
                }
                None => RenameMatch::Removed,
            };
        }
    }
    RenameMatch::Unchanged
}

fn rename_entry(entry: &Entry, new_rel: &str) -> Entry {
    entry.renamed(new_rel).with_mode(entry.mode)
}

/// Applies file/folder renames (including rebasing nested descendants) to `active` and any
/// in-flight `staging` buffer.
fn apply_renames_to_active(active: &mut Active, renames: &[(PathBuf, PathBuf)]) -> bool {
    let mut map: HashMap<String, Option<String>> = HashMap::new();
    for (old_path, new_path) in renames {
        let Some(old_rel) = relative_to_root(&active.root, old_path) else {
            continue;
        };
        if old_rel.is_empty() {
            continue;
        }
        let new_rel = relative_to_root(&active.root, new_path).filter(|r| !r.is_empty());
        map.insert(rel_key(&old_rel), new_rel);
    }
    if map.is_empty() {
        return false;
    }

    let apply_vec = |entries: &[Entry]| -> (Vec<Entry>, bool) {
        let mut changed = false;
        let mut out = Vec::with_capacity(entries.len());
        for e in entries {
            match match_rename(&e.name, &map) {
                RenameMatch::Unchanged => out.push(e.clone()),
                RenameMatch::Renamed(new_rel) => {
                    changed = true;
                    out.push(rename_entry(e, &new_rel));
                }
                RenameMatch::Removed => {
                    changed = true;
                }
            }
        }
        (out, changed)
    };

    let apply_hidden = |set: &HashSet<Arc<str>>| -> HashSet<Arc<str>> {
        let mut out = HashSet::with_capacity(set.len());
        for h in set {
            match match_rename(h, &map) {
                RenameMatch::Unchanged => {
                    out.insert(Arc::clone(h));
                }
                RenameMatch::Renamed(new_rel) => {
                    out.insert(Arc::from(new_rel));
                }
                RenameMatch::Removed => {}
            }
        }
        out
    };

    let (mut updated, changed) = apply_vec(&active.entries);
    if !changed {
        return false;
    }
    active.sort.sort(&mut updated);
    active.entries = Arc::new(updated);
    active.hidden_ancestors = Arc::new(apply_hidden(&active.hidden_ancestors));
    true
}

/// Normalizes requested refresh directories relative to `root`, deduplicating nested targets so
/// refreshing both `a` and `a\b` only walks `a`.
fn normalize_refresh_dirs(root: &Path, dirs: &[PathBuf]) -> (bool, Vec<String>) {
    let mut refresh_root = false;
    let mut rels: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for dir in dirs {
        let Some(rel) = relative_to_root(root, dir) else {
            continue;
        };
        if rel.is_empty() {
            refresh_root = true;
        } else {
            let k = rel_key(&rel);
            if seen.insert(k) {
                rels.push(rel);
            }
        }
    }
    // Sort shortest first so ancestor directories filter out redundant descendants.
    rels.sort_by_key(String::len);
    let mut top_keys: HashSet<String> = HashSet::new();
    let mut deduped: Vec<String> = Vec::new();
    for rel in rels {
        if strictly_inside_any(&rel, &top_keys) {
            continue;
        }
        top_keys.insert(rel_key(&rel));
        deduped.push(rel);
    }
    (refresh_root, deduped)
}

fn is_hidden_dir(rel: &str, hidden_ancestors: &HashSet<Arc<str>>) -> bool {
    if hidden_ancestors.contains(rel) {
        return true;
    }
    for (sep_idx, _) in rel.match_indices(crate::tree::SEP) {
        if hidden_ancestors.contains(&rel[..sep_idx]) {
            return true;
        }
    }
    false
}

/// Replaces descendants of `rel_dirs` in `active` with the freshly scanned `entries` without
/// collapsing entries outside `rel_dirs`.
fn apply_subtree_ready(
    active: &mut Active,
    rel_dirs: &[String],
    mut entries: Vec<Entry>,
    hidden_dirs: Vec<Arc<str>>,
    errors: u32,
    truncated: bool,
    limit: usize,
) {
    let refreshed_keys: HashSet<String> = rel_dirs.iter().map(|d| rel_key(d)).collect();
    let kept: Vec<Entry> = active
        .entries
        .iter()
        .filter(|e| !strictly_inside_any(&e.name, &refreshed_keys))
        .cloned()
        .collect();
    let mut hidden: HashSet<Arc<str>> = active
        .hidden_ancestors
        .iter()
        .filter(|h| !strictly_inside_any(h, &refreshed_keys))
        .cloned()
        .collect();
    hidden.extend(hidden_dirs);

    let room = limit.saturating_sub(kept.len());
    if entries.len() > room {
        entries.truncate(room);
        active.truncated = true;
    }
    active.truncated |= truncated;
    active.errors = active.errors.saturating_add(errors);
    let merged = if entries.is_empty() {
        kept
    } else {
        active.sort.merged(Arc::new(kept), entries, 0)
    };
    active.entries = Arc::new(merged);
    active.hidden_ancestors = Arc::new(hidden);
}

/// Reads the direct entries of `root` on a background thread for targeted root refresh.
fn spawn_root_refresh(
    fs: &Arc<dyn Fs>,
    tx: &flume::WeakSender<Msg>,
    root: PathBuf,
    show_hidden: bool,
    generation: Gen,
    cancel: &Arc<AtomicBool>,
) {
    let fs = Arc::clone(fs);
    let tx = tx.clone();
    let cancel = Arc::clone(cancel);
    let spawned = std::thread::Builder::new()
        .name("subfolders-root".into())
        .spawn(move || {
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            let Ok(iter) = fs.read_dir(&root) else {
                return;
            };
            let entries: Vec<Entry> = iter
                .flatten()
                .filter(|e| !e.concealed(show_hidden))
                .collect();
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            if let Some(tx) = tx.upgrade() {
                let _ = tx.send(Msg::RootRefreshed {
                    generation,
                    show_hidden,
                    entries,
                });
            }
        });
    if let Err(err) = spawned {
        log::error!("failed to spawn subfolders root refresh thread: {err}");
    }
}

/// Walks specific subdirectories on a background thread and delivers all descendants atomically
/// via `Msg::SubtreeReady` so unaffected rows never collapse or flicker.
fn spawn_subtree_walk(
    fs: &Arc<dyn Fs>,
    tx: &flume::WeakSender<Msg>,
    root: PathBuf,
    show_hidden: bool,
    start: Vec<(PathBuf, bool)>,
    limit: usize,
    generation: Gen,
    cancel: &Arc<AtomicBool>,
) {
    let skip_snapshots = skips_snapshots(&root);
    let fs = Arc::clone(fs);
    let tx = tx.clone();
    let cancel = Arc::clone(cancel);
    let spawned = std::thread::Builder::new()
        .name("subfolders-sub".into())
        .spawn(move || {
            let rel_dirs: Vec<String> = start
                .iter()
                .map(|(p, _)| p.to_string_lossy().into_owned())
                .collect();
            let mut queue: std::collections::VecDeque<(PathBuf, bool)> =
                start.into_iter().collect();
            let mut entries: Vec<Entry> = Vec::new();
            let mut hidden_dirs: Vec<Arc<str>> = Vec::new();
            let mut errors: u32 = 0;
            let mut truncated = false;

            'sub: while let Some((rel_dir, ancestor_hidden)) = queue.pop_front() {
                if cancel.load(Ordering::Relaxed) {
                    return;
                }
                let Ok(iter) = fs.read_dir(&root.join(&rel_dir)) else {
                    errors = errors.saturating_add(1);
                    continue;
                };
                let prefix = if rel_dir.as_os_str().is_empty() {
                    String::new()
                } else {
                    let mut p = rel_dir.to_string_lossy().into_owned();
                    p.push(crate::tree::SEP);
                    p
                };
                for item in iter {
                    if cancel.load(Ordering::Relaxed) {
                        return;
                    }
                    let Ok(entry) = item else {
                        errors = errors.saturating_add(1);
                        continue;
                    };
                    if entry.concealed(show_hidden) {
                        continue;
                    }
                    if entries.len() >= limit {
                        truncated = true;
                        break 'sub;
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
                        queue.push_back((PathBuf::from(&*rel_entry.name), entry_hidden));
                    }
                    entries.push(rel_entry);
                }
            }
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            if let Some(tx) = tx.upgrade() {
                let _ = tx.send(Msg::SubtreeReady {
                    generation,
                    rel_dirs,
                    entries,
                    hidden_dirs,
                    errors,
                    truncated,
                });
            }
        });
    if let Err(err) = spawned {
        log::error!("failed to spawn subfolders subtree thread: {err}");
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
                    if stop.load(Ordering::Relaxed) || cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    let listed = fs
                        .read_dir(&root.join(&rel_dir))
                        .ok()
                        .map(Iterator::collect);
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

    fn wait_listing(fs: &FakeFs, path: &Path) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if fs.listings_of(path) > 0 {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("timed out waiting for read_dir on {}", path.display());
    }

    #[test]
    fn mid_scan_cancellation_stops_snapshots_and_exits_cleanly() {
        let fs = FakeFs::new();
        let root = PathBuf::from(if cfg!(windows) {
            r"C:\cancel"
        } else {
            "/cancel"
        });
        let slow = root.join("slow");
        let root_items = vec![dir("fast"), dir("slow"), file("top.txt", 1)];
        fs.insert_dir(&root, root_items.clone());
        fs.insert_dir(root.join("fast"), vec![file("a.txt", 1)]);
        fs.insert_dir(&slow, vec![file("late.txt", 1)]);
        fs.hang(&slow);

        let (tx, rx) = flume::unbounded();
        let svc = SubfolderService::new(
            Arc::clone(&fs) as Arc<dyn Fs>,
            Arc::new(move |snap| {
                let _ = tx.send(snap);
            }),
        );
        let gen1 = svc.start(root, false, SortSpec::default(), Some(Arc::new(root_items)));
        let first = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(first.generation, gen1);
        assert!(first.scanning);

        wait_listing(&fs, &slow);
        svc.stop();
        assert!(svc.current_gen() > gen1);
        fs.release(&slow);

        // Drain anything that raced before stop, then ensure no post-stop `Done` arrives for gen1.
        let deadline = Instant::now() + Duration::from_millis(150);
        while Instant::now() < deadline {
            if let Ok(snap) = rx.recv_timeout(Duration::from_millis(20)) {
                assert!(
                    snap.generation != gen1 || snap.scanning,
                    "cancelled generation must not finish after stop: {snap:?}"
                );
            }
        }
    }

    #[test]
    fn stale_generation_batches_are_dropped_after_restart() {
        let fs = FakeFs::new();
        let root = PathBuf::from(if cfg!(windows) { r"C:\stale" } else { "/stale" });
        let slow = root.join("slow");
        fs.insert_dir(&root, vec![dir("slow"), file("top.txt", 1)]);
        fs.insert_dir(&slow, vec![file("old.txt", 1)]);
        fs.hang(&slow);

        let (tx, rx) = flume::unbounded();
        let svc = SubfolderService::new(
            Arc::clone(&fs) as Arc<dyn Fs>,
            Arc::new(move |snap| {
                let _ = tx.send(snap);
            }),
        );
        let gen1 = svc.start(root.clone(), false, SortSpec::default(), None);
        wait_listing(&fs, &slow);

        // Mutate `slow` and restart with a fresh generation before releasing the hung read.
        fs.remove(&slow, "old.txt");
        fs.add_file(&slow, "fresh.txt", 2);
        let gen2 = svc.start(root, false, SortSpec::default(), None);
        assert!(gen2 > gen1);
        fs.release(&slow);

        let done = wait_done(&rx, gen2);
        let names: Vec<String> = done.entries.iter().map(|e| e.name.to_string()).collect();
        assert!(names.contains(&rel(&["slow", "fresh.txt"])), "{names:?}");
        assert!(!names.contains(&rel(&["slow", "old.txt"])), "{names:?}");
    }

    #[test]
    fn dropping_service_mid_walk_exits_cleanly() {
        let fs = FakeFs::new();
        let root = PathBuf::from(if cfg!(windows) { r"C:\drop" } else { "/drop" });
        let slow = root.join("slow");
        let root_items = vec![dir("slow"), file("top.txt", 1)];
        fs.insert_dir(&root, root_items.clone());
        fs.insert_dir(&slow, vec![file("never.txt", 1)]);
        fs.hang(&slow);

        let (tx, rx) = flume::unbounded();
        let svc = SubfolderService::new(
            Arc::clone(&fs) as Arc<dyn Fs>,
            Arc::new(move |snap| {
                let _ = tx.send(snap);
            }),
        );
        let _gen = svc.start(root, false, SortSpec::default(), Some(Arc::new(root_items)));
        let _initial = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        wait_listing(&fs, &slow);

        // Drop while the lister thread is blocked inside `read_dir(&slow)`.
        drop(svc);
        fs.release(&slow);

        // The coordinator thread exits and drops `sink` (closing `tx`), so `rx` disconnects.
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            match rx.recv_timeout(Duration::from_millis(50)) {
                Err(flume::RecvTimeoutError::Disconnected) => break,
                Ok(_) | Err(flume::RecvTimeoutError::Timeout) => {
                    assert!(
                        Instant::now() < deadline,
                        "coordinator did not exit cleanly after SubfolderService drop"
                    );
                }
            }
        }
    }

    #[test]
    fn changing_sort_spec_mid_stream_resorts_existing_and_incoming_batches() {
        let fs = FakeFs::new();
        let root = PathBuf::from(if cfg!(windows) {
            r"C:\midsort"
        } else {
            "/midsort"
        });
        let slow = root.join("slow");
        let root_items = vec![dir("slow"), file("small.txt", 10), file("med.txt", 100)];
        fs.insert_dir(&root, root_items.clone());
        fs.insert_dir(&slow, vec![file("huge.bin", 5_000)]);
        fs.hang(&slow);

        let (tx, rx) = flume::unbounded();
        let svc = SubfolderService::new(
            Arc::clone(&fs) as Arc<dyn Fs>,
            Arc::new(move |snap| {
                let _ = tx.send(snap);
            }),
        );
        let generation = svc.start(root, false, SortSpec::default(), Some(Arc::new(root_items)));
        let initial = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(initial.scanning);
        wait_listing(&fs, &slow);

        let by_size = SortSpec {
            column: SortColumn::Size,
            ascending: false,
            mixed: true,
            ..SortSpec::default()
        };
        svc.set_sort(by_size);
        let mid = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(mid.scanning);
        assert_eq!(mid.sorted_by, by_size);
        let mid_sizes: Vec<u64> = mid.entries.iter().map(|e| e.size).collect();
        assert_eq!(mid_sizes, vec![100, 10, 0]);

        fs.release(&slow);
        let done = wait_done(&rx, generation);
        assert_eq!(done.sorted_by, by_size);
        let final_sizes: Vec<u64> = done.entries.iter().map(|e| e.size).collect();
        assert_eq!(final_sizes, vec![5_000, 100, 10, 0]);
    }

    #[test]
    fn non_collapsing_refresh_keeps_existing_entries_visible_until_done() {
        let fs = FakeFs::new();
        let root = PathBuf::from(if cfg!(windows) { r"C:\ref" } else { "/ref" });
        let sub = root.join("a");
        fs.insert_dir(&root, vec![dir("a"), file("top.txt", 10)]);
        fs.insert_dir(&sub, vec![file("nested.txt", 20)]);

        let (tx, rx) = flume::unbounded();
        let svc = SubfolderService::new(
            Arc::clone(&fs) as Arc<dyn Fs>,
            Arc::new(move |snap| {
                let _ = tx.send(snap);
            }),
        );
        let gen1 = svc.start(root.clone(), false, SortSpec::default(), None);
        let initial = wait_done(&rx, gen1);
        assert_eq!(initial.entries.len(), 3);

        // Hang `a` and add a new nested file, then trigger non-collapsing refresh.
        fs.add_file(&sub, "added.txt", 30);
        fs.hang(&sub);
        let gen2 = svc.refresh(root, false, SortSpec::default());

        // First snapshot for `gen2` must stay non-empty with previous nested rows intact.
        let scanning_snap = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(scanning_snap.generation, gen2);
        assert!(scanning_snap.scanning);
        let mid_names: Vec<String> = scanning_snap
            .entries
            .iter()
            .map(|e| e.name.to_string())
            .collect();
        assert_eq!(mid_names, vec!["a", &rel(&["a", "nested.txt"]), "top.txt"]);

        fs.release(&sub);
        let done = wait_done(&rx, gen2);
        let done_names: Vec<String> = done.entries.iter().map(|e| e.name.to_string()).collect();
        assert_eq!(
            done_names,
            vec![
                "a".to_owned(),
                rel(&["a", "added.txt"]),
                rel(&["a", "nested.txt"]),
                "top.txt".to_owned(),
            ]
        );
    }

    #[test]
    fn incremental_root_delta_preserves_unaffected_rows() {
        let fs = FakeFs::new();
        let root = PathBuf::from(if cfg!(windows) { r"C:\inc" } else { "/inc" });
        fs.insert_dir(
            &root,
            vec![dir("alpha_dir"), dir("log"), file("root.txt", 1)],
        );
        fs.insert_dir(
            root.join("alpha_dir"),
            vec![dir("deep"), file("nested.txt", 2)],
        );
        fs.insert_dir(
            root.join("alpha_dir").join("deep"),
            vec![file("leaf.rs", 3)],
        );
        fs.insert_dir(root.join("log"), vec![file("development.log", 4)]);

        let (tx, rx) = flume::unbounded();
        let svc = SubfolderService::new(
            Arc::clone(&fs) as Arc<dyn Fs>,
            Arc::new(move |snap| {
                let _ = tx.send(snap);
            }),
        );
        let generation = svc.start(root.clone(), false, SortSpec::default(), None);
        let snap = wait_done(&rx, generation);
        assert_eq!(snap.entries.len(), 7);

        // Root watcher delta adds a file + brand-new folder and removes `root.txt`.
        fs.insert_dir(root.join("new_sub"), vec![file("child.txt", 5)]);
        svc.apply_root_delta(
            root.clone(),
            false,
            Delta {
                upserts: vec![dir("new_sub"), file("added.txt", 6)],
                removed: vec![Arc::from("root.txt")],
            },
        );
        let after_delta = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let names: Vec<String> = after_delta
            .entries
            .iter()
            .map(|e| e.name.to_string())
            .collect();
        assert!(names.contains(&rel(&["alpha_dir", "deep", "leaf.rs"])));
        assert!(names.contains(&rel(&["log", "development.log"])));
        assert!(names.contains(&"added.txt".to_owned()));
        assert!(names.contains(&"new_sub".to_owned()));
        assert!(!names.contains(&"root.txt".to_owned()));

        // Background subtree walk for newly added `new_sub` merges `new_sub/child.txt`.
        let after_new_sub = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(
            after_new_sub
                .entries
                .iter()
                .any(|e| *e.name == rel(&["new_sub", "child.txt"]))
        );

        // Root delta removing `log` prunes both `log` and `log/development.log`.
        svc.apply_root_delta(
            root,
            false,
            Delta {
                upserts: Vec::new(),
                removed: vec![Arc::from("log")],
            },
        );
        let after_rm_dir = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(
            !after_rm_dir
                .entries
                .iter()
                .any(|e| e.name.starts_with("log"))
        );
        assert!(
            after_rm_dir
                .entries
                .iter()
                .any(|e| *e.name == rel(&["alpha_dir", "deep", "leaf.rs"]))
        );
    }

    #[test]
    fn renames_and_subdir_refresh_update_nested_rows_in_place() {
        let fs = FakeFs::new();
        let root = PathBuf::from(if cfg!(windows) { r"C:\ren" } else { "/ren" });
        fs.insert_dir(&root, vec![dir("alpha_dir"), dir("other")]);
        fs.insert_dir(
            root.join("alpha_dir"),
            vec![dir("deep"), file("nested.txt", 2)],
        );
        fs.insert_dir(
            root.join("alpha_dir").join("deep"),
            vec![file("leaf.rs", 3)],
        );
        fs.insert_dir(root.join("other"), vec![file("keep.txt", 5)]);

        let (tx, rx) = flume::unbounded();
        let svc = SubfolderService::new(
            Arc::clone(&fs) as Arc<dyn Fs>,
            Arc::new(move |snap| {
                let _ = tx.send(snap);
            }),
        );
        let generation = svc.start(root.clone(), false, SortSpec::default(), None);
        let _ = wait_done(&rx, generation);

        // In-place rename of a nested file and a nested folder (rebasing descendants).
        svc.apply_renames(vec![(
            root.join("alpha_dir").join("nested.txt"),
            root.join("alpha_dir").join("renamed.txt"),
        )]);
        let after_file_ren = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(
            after_file_ren
                .entries
                .iter()
                .any(|e| *e.name == rel(&["alpha_dir", "renamed.txt"]))
        );
        assert!(
            !after_file_ren
                .entries
                .iter()
                .any(|e| *e.name == rel(&["alpha_dir", "nested.txt"]))
        );

        fs.rename_dir(&root.join("alpha_dir"), &root.join("omega_dir"));
        svc.apply_renames(vec![(root.join("alpha_dir"), root.join("omega_dir"))]);
        let after_dir_ren = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(
            !after_dir_ren
                .entries
                .iter()
                .any(|e| e.name.starts_with("alpha_dir"))
        );
        assert!(
            after_dir_ren
                .entries
                .iter()
                .any(|e| *e.name == rel(&["omega_dir", "deep", "leaf.rs"]))
        );
        assert!(
            after_dir_ren
                .entries
                .iter()
                .any(|e| *e.name == rel(&["omega_dir", "renamed.txt"]))
        );

        // Targeted subdir refresh picks up changes inside `omega_dir/deep` without collapsing
        // siblings or other subtrees.
        let deep = root.join("omega_dir").join("deep");
        fs.remove(&deep, "leaf.rs");
        fs.add_file(&deep, "created.txt", 9);
        svc.refresh_dirs(root, false, vec![deep]);
        let after_sub_ref = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(
            after_sub_ref
                .entries
                .iter()
                .any(|e| *e.name == rel(&["omega_dir", "deep", "created.txt"]))
        );
        assert!(
            !after_sub_ref
                .entries
                .iter()
                .any(|e| *e.name == rel(&["omega_dir", "deep", "leaf.rs"]))
        );
        assert!(
            after_sub_ref
                .entries
                .iter()
                .any(|e| *e.name == rel(&["omega_dir", "renamed.txt"]))
        );
        assert!(
            after_sub_ref
                .entries
                .iter()
                .any(|e| *e.name == rel(&["other", "keep.txt"]))
        );
    }

    #[test]
    fn concurrent_root_delta_and_subdir_refresh_survive_in_flight_staging_swap() {
        let fs = FakeFs::new();
        let root = PathBuf::from(if cfg!(windows) { r"C:\stage" } else { "/stage" });
        let slow = root.join("slow");
        let fast = root.join("fast");
        fs.insert_dir(
            &root,
            vec![
                dir("fast"),
                dir("slow"),
                file("keep.txt", 1),
                file("gone.txt", 2),
            ],
        );
        fs.insert_dir(&fast, vec![file("old_nested.txt", 3)]);
        fs.insert_dir(&slow, vec![file("deep.txt", 4)]);

        let (tx, rx) = flume::unbounded();
        let svc = SubfolderService::new(
            Arc::clone(&fs) as Arc<dyn Fs>,
            Arc::new(move |snap| {
                let _ = tx.send(snap);
            }),
        );
        let gen1 = svc.start(root.clone(), false, SortSpec::default(), None);
        let _ = wait_done(&rx, gen1);

        // Hang `slow` so `refresh` stays in staging after already reading `root` and `fast`.
        fs.hang(&slow);
        let gen2 = svc.refresh(root.clone(), false, SortSpec::default());
        let scanning = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(scanning.generation, gen2);
        assert!(scanning.scanning);
        wait_listing(&fs, &slow);

        // While staging is blocked on `slow`, mutate both root (via ApplyRootDelta) and `fast`
        // (via targeted refresh_dirs) AFTER the walk already listed `root` and `fast`!
        fs.add_file(&root, "concurrent_root.txt", 10);
        fs.remove(&root, "gone.txt");
        svc.apply_root_delta(
            root.clone(),
            false,
            Delta {
                upserts: vec![file("concurrent_root.txt", 10)],
                removed: vec![Arc::from("gone.txt")],
            },
        );
        let after_delta = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(after_delta.scanning);
        assert!(
            after_delta
                .entries
                .iter()
                .any(|e| &*e.name == "concurrent_root.txt")
        );
        assert!(!after_delta.entries.iter().any(|e| &*e.name == "gone.txt"));

        fs.remove(&fast, "old_nested.txt");
        fs.add_file(&fast, "concurrent_nested.txt", 20);
        svc.refresh_dirs(root, false, vec![fast]);
        let after_sub = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(after_sub.scanning);
        assert!(
            after_sub
                .entries
                .iter()
                .any(|e| *e.name == rel(&["fast", "concurrent_nested.txt"]))
        );

        // Release `slow` so `Done` swaps staging in and replays the concurrent updates.
        fs.release(&slow);
        let done = wait_done(&rx, gen2);
        let names: Vec<String> = done.entries.iter().map(|e| e.name.to_string()).collect();
        assert!(
            names.contains(&"concurrent_root.txt".to_owned()),
            "{names:?}"
        );
        assert!(!names.contains(&"gone.txt".to_owned()), "{names:?}");
        assert!(
            names.contains(&rel(&["fast", "concurrent_nested.txt"])),
            "{names:?}"
        );
        assert!(
            !names.contains(&rel(&["fast", "old_nested.txt"])),
            "{names:?}"
        );
        assert!(names.contains(&rel(&["slow", "deep.txt"])), "{names:?}");
    }
}
