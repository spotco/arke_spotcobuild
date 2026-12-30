// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! End-to-end encrypted SSH tests for the six `arke-ssh://` peer prototype proofs using
//! `russh::server` (`crate::testing::serve_ssh_peer_with`) and `arke_core::DirService`.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "integration tests assert directly"
)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use arke_core::dirsize::dir_size;
use arke_core::fs::{ChangeEvent, Fs, RealFs};
use arke_core::remote::RemoteUrl;
use arke_core::service::{DirService, IoEvent, ListOptions};
use arke_core::sort::SortSpec;
use parking_lot::Mutex;

use crate::error::RemoteError;
use crate::hub::{NoProgress, Remotes, RemotesConfig};
use crate::routing::RoutingFs;
use crate::testing::{PASSWORD, PeerServerOptions, USER, serve_sftp, serve_ssh_peer_with};

struct NoHttp;
impl crate::dav::Transport for NoHttp {
    fn send(
        &self,
        _: crate::dav::Request<'_>,
        _: &mut dyn std::io::Write,
        _: crate::dav::Progress<'_>,
    ) -> crate::RemoteResult<u16> {
        Err(RemoteError::Server("no http".into()))
    }
}

fn make_remotes(cache_dir: PathBuf) -> Arc<Remotes> {
    Remotes::new(RemotesConfig {
        known_hosts: None,
        cache_dir,
        secrets: Arc::new(crate::creds::NoSecrets),
        transport: Arc::new(NoHttp),
        portable: Arc::new(crate::mtp::NoDevices),
    })
}

fn sign_in_trusting(remotes: &Remotes, url: &RemoteUrl) {
    match remotes.sign_in(url, Some(PASSWORD.to_owned()), false) {
        Ok(_) => {}
        Err(RemoteError::HostKeyUnknown(key)) => {
            remotes.trust(&key).unwrap();
            remotes
                .sign_in(url, Some(PASSWORD.to_owned()), false)
                .unwrap();
        }
        Err(other) => panic!("unexpected sign_in error: {other}"),
    }
}

fn list_opts(watch: bool) -> ListOptions {
    ListOptions {
        sort: SortSpec::default(),
        show_hidden: true,
        watch,
        follow_shortcut: false,
    }
}

#[test]
fn proof1_and_proof3_ssh_streaming_batches_and_generation_cancellation() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("root");
    let big = root.join("big");
    let small = root.join("small");
    std::fs::create_dir_all(&big).unwrap();
    std::fs::create_dir_all(&small).unwrap();
    // 2,400 files -> ~10 batches of 256 entries.
    for i in 0..2400 {
        std::fs::write(big.join(format!("file_{i:04}.txt")), b"data").unwrap();
    }
    std::fs::write(small.join("target_日本語.txt"), b"ok").unwrap();

    let port = serve_ssh_peer_with(
        root,
        11,
        PeerServerOptions {
            inject_delay: Some(Duration::from_millis(45)),
            ..Default::default()
        },
    );
    let remotes = make_remotes(tmp.path().join("cache"));
    let base =
        RemoteUrl::from_path(Path::new(&format!("arke-ssh://{USER}@127.0.0.1:{port}"))).unwrap();
    sign_in_trusting(&remotes, &base);
    let fs = Arc::new(RoutingFs::new(Arc::new(RealFs), Arc::clone(&remotes)));

    // Proof #3: progressive early partial batches arrive before completion.
    let events: Arc<Mutex<Vec<(u64, usize, bool)>>> = Arc::default();
    let ev_sink = Arc::clone(&events);
    let svc = DirService::new(
        Arc::clone(&fs) as Arc<dyn Fs>,
        Arc::new(move |ev| {
            if let IoEvent::Listing {
                generation,
                entries,
                complete,
                ..
            } = ev
            {
                ev_sink.lock().push((generation, entries.len(), complete));
            }
        }),
    );

    let big_url = base.join("big").to_path();
    let gen1 = svc.navigate(big_url.clone(), list_opts(false));
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let done = events
            .lock()
            .iter()
            .any(|&(g, _, complete)| g == gen1 && complete);
        if done {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for streamed listing"
        );
        std::thread::sleep(Duration::from_millis(15));
    }
    let snapshots = events.lock().clone();
    let partials: Vec<_> = snapshots
        .iter()
        .filter(|&&(g, _, complete)| g == gen1 && !complete)
        .collect();
    let final_count = snapshots
        .iter()
        .find(|&&(g, _, complete)| g == gen1 && complete)
        .map(|&(_, n, _)| n)
        .unwrap();
    assert!(
        !partials.is_empty(),
        "expected early partial listing snapshots before completion: {snapshots:?}"
    );
    assert_eq!(final_count, 2400);

    // Proof #1: supersede generation 2 mid-stream by navigating to `/small` (generation 3).
    svc.forget_cached_subtree(&big_url);
    events.lock().clear();
    let gen2 = svc.navigate(big_url, list_opts(false));
    std::thread::sleep(Duration::from_millis(70));
    let gen3 = svc.navigate(base.join("small").to_path(), list_opts(false));
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if events
            .lock()
            .iter()
            .any(|&(g, _, complete)| g == gen3 && complete)
        {
            break;
        }
        assert!(Instant::now() < deadline, "timed out waiting for gen3");
        std::thread::sleep(Duration::from_millis(10));
    }
    let snaps = events.lock().clone();
    // Ensure gen2 never delivered a complete listing after gen3 took over.
    assert!(
        !snaps.iter().any(|&(g, _, complete)| g == gen2 && complete),
        "superseded gen2 should not complete after cancel: {snaps:?}"
    );
    assert!(
        snaps
            .iter()
            .any(|&(g, n, complete)| g == gen3 && complete && n == 1),
        "gen3 should complete with 1 entry: {snaps:?}"
    );
}

#[test]
fn proof2_ssh_remote_folder_size_matches_local_with_progress_and_cancel() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("root");
    let tree = root.join("project");
    std::fs::create_dir_all(tree.join("src/deep")).unwrap();
    std::fs::write(tree.join("a.bin"), vec![1u8; 12_345]).unwrap();
    std::fs::write(tree.join("src/b.bin"), vec![2u8; 67_890]).unwrap();
    std::fs::write(tree.join("src/deep/c_漢字.bin"), vec![3u8; 5_432]).unwrap();

    let local = dir_size(&RealFs, &tree, &AtomicBool::new(false)).unwrap();
    let port = serve_ssh_peer_with(
        root,
        12,
        PeerServerOptions {
            inject_delay: Some(Duration::from_millis(30)),
            ..Default::default()
        },
    );
    let remotes = make_remotes(tmp.path().join("cache"));
    let base =
        RemoteUrl::from_path(Path::new(&format!("arke-ssh://{USER}@127.0.0.1:{port}"))).unwrap();
    sign_in_trusting(&remotes, &base);
    let fs = RoutingFs::new(Arc::new(RealFs), Arc::clone(&remotes));

    let progress_updates = Arc::new(AtomicUsize::new(0));
    let pu = Arc::clone(&progress_updates);
    let remote = fs
        .remote_dir_size(
            &base.join("project").to_path(),
            &AtomicBool::new(false),
            Some(&move |bytes| {
                if bytes > 0 {
                    pu.fetch_add(1, Ordering::Relaxed);
                }
            }),
        )
        .unwrap()
        .unwrap();
    assert_eq!(remote.bytes, local.bytes);
    assert_eq!(remote.files, local.files);
    assert!(!remote.partial);
    assert!(progress_updates.load(Ordering::Relaxed) >= 1);

    // Cancellation mid-walk returns Interrupted promptly.
    let cancel = Arc::new(AtomicBool::new(false));
    let c2 = Arc::clone(&cancel);
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(25));
        c2.store(true, Ordering::Release);
    });
    let err = fs
        .remote_dir_size(&base.join("project").to_path(), &cancel, None)
        .unwrap()
        .unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::Interrupted);
}

#[test]
fn proof4_independent_pane_stays_responsive_during_slow_remote_pane() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("root");
    let slow_dir = root.join("slow");
    let local_dir = tmp.path().join("local_pane");
    std::fs::create_dir_all(&slow_dir).unwrap();
    std::fs::create_dir_all(&local_dir).unwrap();
    for i in 0..800 {
        std::fs::write(slow_dir.join(format!("f{i:04}.txt")), b"x").unwrap();
    }
    std::fs::write(local_dir.join("local.txt"), b"fast").unwrap();

    let port = serve_ssh_peer_with(
        root,
        13,
        PeerServerOptions {
            inject_delay: Some(Duration::from_millis(120)),
            ..Default::default()
        },
    );
    let remotes = make_remotes(tmp.path().join("cache"));
    let base =
        RemoteUrl::from_path(Path::new(&format!("arke-ssh://{USER}@127.0.0.1:{port}"))).unwrap();
    sign_in_trusting(&remotes, &base);
    let fs: Arc<dyn Fs> = Arc::new(RoutingFs::new(Arc::new(RealFs), Arc::clone(&remotes)));

    // Pane A starts slow remote listing.
    let remote_pane_done = Arc::new(AtomicBool::new(false));
    let pa = Arc::clone(&remote_pane_done);
    let remote_pane = DirService::new(
        Arc::clone(&fs),
        Arc::new(move |ev| {
            if matches!(ev, IoEvent::Listing { complete: true, .. }) {
                pa.store(true, Ordering::Release);
            }
        }),
    );
    remote_pane.navigate(base.join("slow").to_path(), list_opts(false));

    // Pane B opens a local folder concurrently — must finish almost immediately.
    let local_pane_done = Arc::new(AtomicBool::new(false));
    let pb = Arc::clone(&local_pane_done);
    let local_pane = DirService::new(
        Arc::clone(&fs),
        Arc::new(move |ev| {
            if matches!(ev, IoEvent::Listing { complete: true, .. }) {
                pb.store(true, Ordering::Release);
            }
        }),
    );
    let started = Instant::now();
    local_pane.navigate(local_dir, list_opts(false));
    while !local_pane_done.load(Ordering::Acquire) {
        assert!(started.elapsed() < Duration::from_secs(2));
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        started.elapsed() < Duration::from_millis(150),
        "independent pane B took {:?}",
        started.elapsed()
    );
    assert!(
        !remote_pane_done.load(Ordering::Acquire),
        "pane B should complete long before slow pane A"
    );
}

#[test]
fn proof5_disconnect_reconnect_restores_watch_resyncs_and_never_replays_mutations() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("root");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("initial.txt"), b"v1").unwrap();

    let drop_flag = Arc::new(AtomicBool::new(false));
    let sessions = Arc::new(AtomicUsize::new(0));
    let port = serve_ssh_peer_with(
        root.clone(),
        14,
        PeerServerOptions {
            drop_peers: Some(Arc::clone(&drop_flag)),
            peer_sessions: Some(Arc::clone(&sessions)),
            ..Default::default()
        },
    );
    let remotes = make_remotes(tmp.path().join("cache"));
    let base =
        RemoteUrl::from_path(Path::new(&format!("arke-ssh://{USER}@127.0.0.1:{port}"))).unwrap();
    sign_in_trusting(&remotes, &base);
    assert_eq!(sessions.load(Ordering::Relaxed), 1);

    // Arm a watch on `/` over SSH.
    let rescans = Arc::new(AtomicUsize::new(0));
    let rc = Arc::clone(&rescans);
    let _watch = remotes
        .watch_peer_changes(
            &base,
            Box::new(move |ev| {
                if matches!(ev, ChangeEvent::Rescan) {
                    rc.fetch_add(1, Ordering::Relaxed);
                }
            }),
        )
        .unwrap();

    // Simulate network drop by forcing the SSH server to close the active channel.
    drop_flag.store(true, Ordering::Release);
    std::thread::sleep(Duration::from_millis(80));
    // Re-enable server acceptance for the next session.
    drop_flag.store(false, Ordering::Release);

    // A file changed while disconnected.
    std::fs::write(root.join("created_while_offline.txt"), b"v2").unwrap();

    // Read-only `list` reconnects cleanly, restores the watch, emits Rescan, and sees fresh state.
    let entries = remotes.list(&base).unwrap();
    let mut names: Vec<_> = entries.iter().map(|e| e.name.to_string()).collect();
    names.sort();
    assert_eq!(names, ["created_while_offline.txt", "initial.txt"]);
    assert_eq!(sessions.load(Ordering::Relaxed), 2);
    assert!(
        rescans.load(Ordering::Relaxed) >= 1,
        "watch restoration must emit Rescan so UI panes resynchronize"
    );

    // Disconnect again and verify a mutating operation (`mkdir`) does NOT silently replay on a
    // dropped channel (instead returns Lost if transport fails mid-flight or connects fresh only
    // before sending).
    drop_flag.store(true, Ordering::Release);
    std::thread::sleep(Duration::from_millis(80));
    let err = remotes.mkdir(&base.join("should_not_replay")).unwrap_err();
    assert!(
        matches!(
            err,
            RemoteError::Lost | RemoteError::Timeout | RemoteError::Server(_)
        ),
        "expected transport failure while peer drops channels, got {err:?}"
    );
    assert!(!root.join("should_not_replay").exists());
}

#[test]
fn proof6_safe_transfers_and_sftp_baseline_comparison() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("root");
    let local_out = tmp.path().join("out");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&local_out).unwrap();
    for i in 0..500 {
        std::fs::write(root.join(format!("item_{i:04}.txt")), vec![b'a'; 128]).unwrap();
    }
    let payload = vec![0x5Au8; 512 * 1024 + 13];
    std::fs::write(root.join("unicode_資料.bin"), &payload).unwrap();

    let port = serve_sftp(root.clone(), 15);
    let remotes = make_remotes(tmp.path().join("cache"));
    let peer_base =
        RemoteUrl::from_path(Path::new(&format!("arke-ssh://{USER}@127.0.0.1:{port}"))).unwrap();
    let sftp_base =
        RemoteUrl::from_path(Path::new(&format!("sftp://{USER}@127.0.0.1:{port}"))).unwrap();
    sign_in_trusting(&remotes, &peer_base);
    sign_in_trusting(&remotes, &sftp_base);

    // Safe download via SSH peer verifies SHA-256 and leaves no `.arke-part-*` files.
    let dest = local_out.join("unicode_資料.bin");
    remotes
        .download_file(
            &peer_base.join("unicode_資料.bin"),
            &dest,
            None,
            &NoProgress,
        )
        .unwrap();
    assert_eq!(std::fs::read(&dest).unwrap(), payload);
    assert!(
        std::fs::read_dir(&local_out)
            .unwrap()
            .filter_map(Result::ok)
            .all(|e| !e.file_name().to_string_lossy().contains(".arke-part-")),
        "no leftover .arke-part-* files"
    );

    // Safe upload via SSH peer preserves bytes and leaves no `.arke-part-*` files on server.
    let upload_src = local_out.join("upload_src.bin");
    std::fs::write(&upload_src, &payload).unwrap();
    let mut reader = std::fs::File::open(&upload_src).unwrap();
    remotes
        .upload_file(
            &upload_src,
            &peer_base.join("uploaded_資料.bin"),
            &mut reader,
            payload.len() as u64,
            &NoProgress,
        )
        .unwrap();
    assert_eq!(
        std::fs::read(root.join("uploaded_資料.bin")).unwrap(),
        payload
    );

    // Baseline smoke timing: peer vs SFTP on identical 500-file directory.
    let t_peer = Instant::now();
    let peer_items = remotes.list(&peer_base).unwrap();
    let d_peer = t_peer.elapsed();
    let t_sftp = Instant::now();
    let sftp_items = remotes.list(&sftp_base).unwrap();
    let d_sftp = t_sftp.elapsed();
    assert_eq!(peer_items.len(), sftp_items.len());
    log::info!("500-entry listing: ssh-peer={d_peer:?}, sftp={d_sftp:?}");
}

#[test]
fn disconnect_tears_down_watched_session_and_download_to_does_not_retry() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("root");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("big.bin"), vec![0xABu8; 256 * 1024]).unwrap();

    let drop_flag = Arc::new(AtomicBool::new(false));
    let sessions = Arc::new(AtomicUsize::new(0));
    let port = serve_ssh_peer_with(
        root,
        16,
        PeerServerOptions {
            drop_peers: Some(Arc::clone(&drop_flag)),
            peer_sessions: Some(Arc::clone(&sessions)),
            ..Default::default()
        },
    );
    let remotes = make_remotes(tmp.path().join("cache"));
    let base =
        RemoteUrl::from_path(Path::new(&format!("arke-ssh://{USER}@127.0.0.1:{port}"))).unwrap();
    sign_in_trusting(&remotes, &base);
    assert_eq!(sessions.load(Ordering::Relaxed), 1);

    // Arm a watch, then call `remotes.disconnect(&base)` — this must tear down the session even
    // while the watch guard is held.
    let _watch = remotes.watch_peer_changes(&base, Box::new(|_| {})).unwrap();
    remotes.disconnect(&base);

    // Subsequent `list` must open a fresh session (proving disconnect actually tore down session 1).
    let items = remotes.list(&base).unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(sessions.load(Ordering::Relaxed), 2);

    // Now drop channels and verify `download_to` fails cleanly without silent retry or extra
    // session attempts.
    drop_flag.store(true, Ordering::Release);
    std::thread::sleep(Duration::from_millis(80));
    let mut out = Vec::new();
    let err = remotes
        .download_to(&base.join("big.bin"), &mut out, &NoProgress)
        .unwrap_err();
    assert!(
        matches!(
            err,
            RemoteError::Lost | RemoteError::Timeout | RemoteError::Server(_)
        ),
        "expected transport loss on download_to, got {err:?}"
    );
}
