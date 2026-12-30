// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! Safe streaming partial-file staging writer for SSH peer transfers.
//!
//! Design comparison with Faro's `partfile.rs` and Arke's existing `replace_file` /
//! `Remotes::download_file`:
//! - Never writes directly into the destination path (even for brand-new files), eliminating
//!   half-written files if the process crashes or the SSH connection drops mid-transfer.
//! - Stages into a unique sibling `<name>.arke-part-<pid>-<seq>` file in the same directory
//!   (same filesystem/volume, so placement is an atomic metadata rename).
//! - Streams sequential chunks while incrementally hashing SHA-256 (single pass, bounded RAM).
//! - Calls `sync_all()` before placement so a power cut cannot leave a zero-filled target.
//! - Enforces collision policy (`FailIfExists` vs `Overwrite`) and removes the `.arke-part-*`
//!   file automatically on drop if not committed.

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

use sha2::{Digest as _, Sha256};

/// Suffix prefix identifying in-progress Arke partial transfer files.
pub const PART_MARKER: &str = ".arke-part-";
/// Process-wide monotonic sequence for unique staging file names.
static NEXT_SEQ: AtomicU64 = AtomicU64::new(1);
/// Maximum base filename prefix bytes kept in a staging filename so `<prefix>.arke-part-<pid>-<seq>`
/// stays well within 255-byte filesystem `NAME_MAX` even for long UTF-8 names.
const MAX_STAGING_PREFIX: usize = 160;

/// How committing a completed partial file handles an existing destination.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CollisionPolicy {
    /// Fail with `AlreadyExists` if the target exists (never silently overwrite).
    FailIfExists,
    /// Atomically replace an existing file at the destination once synced and verified.
    Overwrite,
}

/// Summary returned after a partial file is verified and placed at its final destination.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommittedFile {
    /// Final destination path.
    pub dest: PathBuf,
    /// Total bytes written and verified.
    pub bytes: u64,
    /// Verified SHA-256 digest of the written file.
    pub sha256: [u8; 32],
}

/// A streaming partial file staged beside `dest`. Dropping it without calling [`Self::commit`]
/// removes the temporary `.arke-part-*` file automatically.
pub struct SafePartFile {
    dest: PathBuf,
    part_path: PathBuf,
    policy: CollisionPolicy,
    file: Option<File>,
    hasher: Sha256,
    written: u64,
    expected_size: Option<u64>,
    committed: bool,
}

impl SafePartFile {
    /// Creates a unique sibling `.arke-part-*` staging file beside `dest`.
    ///
    /// When `policy == CollisionPolicy::FailIfExists` and `dest` already exists, fails fast
    /// before transferring any bytes.
    pub fn create(
        dest: PathBuf,
        policy: CollisionPolicy,
        expected_size: Option<u64>,
    ) -> io::Result<Self> {
        if dest.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "destination is a directory",
            ));
        }
        // Use `symlink_metadata` so dangling symlinks are detected and never clobbered.
        if policy == CollisionPolicy::FailIfExists && std::fs::symlink_metadata(&dest).is_ok() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "destination already exists",
            ));
        }
        let parent = dest.parent().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "destination has no parent")
        })?;
        if !parent.exists() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "destination parent folder does not exist",
            ));
        }
        let base_name = dest
            .file_name()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "destination has no name"))?
            .to_string_lossy();
        let prefix = truncate_utf8(&base_name, MAX_STAGING_PREFIX);

        let pid = std::process::id();
        let mut last_err = None;
        for _ in 0..16 {
            let seq = NEXT_SEQ.fetch_add(1, Ordering::Relaxed);
            let part_name = format!("{prefix}{PART_MARKER}{pid}-{seq}");
            let part_path = parent.join(part_name);
            let mut opts = OpenOptions::new();
            opts.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt as _;
                // Restrictive permissions while staging so private replacements are never exposed.
                opts.mode(0o600);
            }
            match opts.open(&part_path) {
                Ok(file) => {
                    return Ok(Self {
                        dest,
                        part_path,
                        policy,
                        file: Some(file),
                        hasher: Sha256::new(),
                        written: 0,
                        expected_size,
                        committed: false,
                    });
                }
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                    last_err = Some(err);
                }
                Err(err) => return Err(err),
            }
        }
        Err(last_err.unwrap_or_else(|| io::Error::other("could not allocate staging file")))
    }

    /// Path of the temporary staging file.
    pub fn part_path(&self) -> &Path {
        &self.part_path
    }

    /// Total bytes written to the staging file so far.
    pub const fn written(&self) -> u64 {
        self.written
    }

    /// Appends a sequential chunk at `offset`, updating the incremental SHA-256 digest.
    pub fn write_chunk(&mut self, offset: u64, data: &[u8]) -> io::Result<u64> {
        if offset != self.written {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "non-sequential chunk offset: expected {}, got {offset}",
                    self.written
                ),
            ));
        }
        if let Some(expected) = self.expected_size
            && self.written.saturating_add(data.len() as u64) > expected
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "written bytes exceed expected file size",
            ));
        }
        let file = self
            .file
            .as_mut()
            .ok_or_else(|| io::Error::other("staging file already closed"))?;
        file.write_all(data)?;
        self.hasher.update(data);
        self.written = self.written.saturating_add(data.len() as u64);
        Ok(self.written)
    }

    /// Flushes and `sync_all`s the staging file, verifies expected size and optional SHA-256,
    /// sets optional `modified` time, and atomically places it at `dest`.
    pub fn commit(
        mut self,
        expected_sha256: Option<[u8; 32]>,
        modified: Option<SystemTime>,
    ) -> io::Result<CommittedFile> {
        if let Some(expected) = self.expected_size
            && self.written != expected
        {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                format!(
                    "incomplete transfer: got {} of {expected} bytes",
                    self.written
                ),
            ));
        }
        let digest_bytes = self.hasher.clone().finalize();
        let mut sha256 = [0u8; 32];
        sha256.copy_from_slice(&digest_bytes);
        if let Some(expected) = expected_sha256
            && sha256 != expected
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "SHA-256 integrity verification failed",
            ));
        }

        let mut file = self
            .file
            .take()
            .ok_or_else(|| io::Error::other("staging file already closed"))?;
        file.flush()?;
        if let Some(time) = modified {
            // Set modified timestamp BEFORE syncing so durability covers the metadata too.
            let _ = file.set_modified(time);
        }
        #[cfg(unix)]
        preserve_or_default_unix_mode(&file, &self.dest, self.policy);
        file.sync_all()?;
        drop(file);

        place_staged(&self.part_path, &self.dest, self.policy)?;
        self.committed = true;
        Ok(CommittedFile {
            dest: self.dest.clone(),
            bytes: self.written,
            sha256,
        })
    }

    /// Explicitly aborts and deletes the staging file.
    pub fn abort(mut self) {
        self.cleanup();
        self.committed = true;
    }

    fn cleanup(&mut self) {
        drop(self.file.take());
        if !self.committed {
            let _ = std::fs::remove_file(&self.part_path);
        }
    }
}

impl Drop for SafePartFile {
    fn drop(&mut self) {
        self.cleanup();
    }
}

/// Truncates `s` to at most `max_bytes` on a UTF-8 character boundary.
fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// On Unix, preserves an existing destination's permissions when overwriting, or sets `0o644`
/// for newly created files (staging started at `0o600` for confidentiality during transfer).
#[cfg(unix)]
fn preserve_or_default_unix_mode(file: &File, dest: &Path, policy: CollisionPolicy) {
    use std::os::unix::fs::PermissionsExt as _;
    let mode = if policy == CollisionPolicy::Overwrite
        && let Ok(meta) = std::fs::symlink_metadata(dest)
        && !meta.is_symlink()
    {
        meta.permissions().mode() & 0o777
    } else {
        0o644
    };
    let _ = file.set_permissions(std::fs::Permissions::from_mode(mode));
}

/// Atomically places `part_path` at `dest` according to `policy`.
fn place_staged(part_path: &Path, dest: &Path, policy: CollisionPolicy) -> io::Result<()> {
    match policy {
        CollisionPolicy::FailIfExists => {
            // `hard_link` fails atomically with `AlreadyExists` if another writer created `dest`
            // (including a dangling symlink). Fail closed on any error instead of falling back
            // to a clobbering `rename`.
            std::fs::hard_link(part_path, dest)?;
            let _ = std::fs::remove_file(part_path);
            Ok(())
        }
        CollisionPolicy::Overwrite => std::fs::rename(part_path, dest),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interrupted_write_leaves_no_part_file_and_preserves_original() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("doc.bin");
        std::fs::write(&target, b"original-data").unwrap();

        let part_path = {
            let mut staged =
                SafePartFile::create(target.clone(), CollisionPolicy::Overwrite, Some(100))
                    .unwrap();
            staged.write_chunk(0, b"partial-new").unwrap();
            let p = staged.part_path().to_path_buf();
            assert!(p.exists());
            p
            // Dropped without commit -> simulates crash/cancel/disconnect.
        };

        assert!(!part_path.exists(), "part file cleaned up on drop");
        assert_eq!(
            std::fs::read(&target).unwrap(),
            b"original-data",
            "original file untouched"
        );
    }

    #[test]
    fn fail_if_exists_refuses_collision_and_cleans_up() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("keep.txt");
        std::fs::write(&target, b"keep").unwrap();

        let err = SafePartFile::create(target, CollisionPolicy::FailIfExists, None)
            .err()
            .unwrap();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);

        // Race-window collision: target created after staging started.
        let target2 = dir.path().join("race.txt");
        let mut staged =
            SafePartFile::create(target2.clone(), CollisionPolicy::FailIfExists, Some(3)).unwrap();
        let part_path = staged.part_path().to_path_buf();
        staged.write_chunk(0, b"new").unwrap();
        std::fs::write(&target2, b"winner").unwrap();
        let err = staged.commit(None, None).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert!(!part_path.exists());
        assert_eq!(std::fs::read(&target2).unwrap(), b"winner");
    }

    #[test]
    fn verifies_sha256_and_atomically_replaces_on_overwrite() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("payload.bin");
        std::fs::write(&target, b"old").unwrap();

        let payload = b"verified-new-payload";
        let expected: [u8; 32] = Sha256::digest(payload).into();

        // Wrong hash fails and preserves original.
        let mut bad = SafePartFile::create(
            target.clone(),
            CollisionPolicy::Overwrite,
            Some(payload.len() as u64),
        )
        .unwrap();
        bad.write_chunk(0, payload).unwrap();
        let bad_err = bad.commit(Some([0u8; 32]), None).unwrap_err();
        assert_eq!(bad_err.kind(), io::ErrorKind::InvalidData);
        assert_eq!(std::fs::read(&target).unwrap(), b"old");

        // Matching hash commits atomically.
        let mut good = SafePartFile::create(
            target.clone(),
            CollisionPolicy::Overwrite,
            Some(payload.len() as u64),
        )
        .unwrap();
        good.write_chunk(0, &payload[..8]).unwrap();
        good.write_chunk(8, &payload[8..]).unwrap();
        let committed = good.commit(Some(expected), None).unwrap();
        assert_eq!(committed.bytes, payload.len() as u64);
        assert_eq!(committed.sha256, expected);
        assert_eq!(std::fs::read(&target).unwrap(), payload);
    }
}
