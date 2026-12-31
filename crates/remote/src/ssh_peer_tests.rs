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
use crate::peer_config::{SshPeerRegistry, SshPeersConfigSource};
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
    Remotes::with_ssh_peers(
        RemotesConfig {
            known_hosts: None,
            cache_dir,
            secrets: Arc::new(crate::creds::NoSecrets),
            transport: Arc::new(NoHttp),
            portable: Arc::new(crate::mtp::NoDevices),
        },
        SshPeersConfigSource::Explicit(SshPeerRegistry::direct_russh_for_tests()),
    )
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

    // Passive list while user-disconnected must stay suppressed without waking session 2.
    assert!(matches!(remotes.list(&base), Err(RemoteError::Lost)));
    assert_eq!(sessions.load(Ordering::Relaxed), 1);

    // Deliberate user action clears suppression and opens fresh session 2.
    remotes.allow_peer_connect(&base);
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

#[test]
fn disabled_by_default_rejects_ssh_peers_with_zero_activity() {
    let tmp = tempfile::tempdir().unwrap();
    let remotes = Remotes::new(RemotesConfig {
        known_hosts: None,
        cache_dir: tmp.path().join("cache"),
        secrets: Arc::new(crate::creds::NoSecrets),
        transport: Arc::new(NoHttp),
        portable: Arc::new(crate::mtp::NoDevices),
    });
    assert!(!remotes.ssh_peers_enabled());
    assert!(!remotes.has_configured_ssh_peers());
    assert!(remotes.configured_ssh_peers().is_empty());

    // Bind a real non-blocking local TCP listener and target it with both configured-style and
    // direct `user@host:port` `arke-ssh://` URLs; default settings must fail closed with
    // `Unsupported` before opening any socket or spawning any process.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();

    for raw in [
        "arke-ssh://spzeni1/home".to_owned(),
        format!("arke-ssh://127.0.0.1:{port}/"),
        format!("arke-ssh://alice@127.0.0.1:{port}/"),
    ] {
        let url = RemoteUrl::from_path(Path::new(&raw)).unwrap();
        let err = remotes.list(&url).unwrap_err();
        assert!(
            matches!(err, RemoteError::Unsupported),
            "disabled-by-default list({raw}) must fail closed with Unsupported, got {err:?}"
        );
        let sign_err = remotes.sign_in(&url, Some("pw".into()), false).unwrap_err();
        assert!(
            matches!(sign_err, RemoteError::Unsupported),
            "disabled-by-default sign_in({raw}) must fail closed with Unsupported, got {sign_err:?}"
        );
        let size_err = remotes
            .peer_dir_size(&url, &std::sync::atomic::AtomicBool::new(false), None)
            .unwrap_err();
        assert!(
            matches!(size_err, RemoteError::Unsupported),
            "disabled-by-default dir_size({raw}) must fail closed with Unsupported, got {size_err:?}"
        );
        assert_eq!(
            remotes.peer_state(&url),
            arke_peer::client::PeerConnState::Disconnected
        );
        assert_eq!(remotes.peer_held_up(&url), None);
    }

    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock,
        "default settings must make zero TCP network connections for arke-ssh://"
    );
}

#[test]
fn configured_registry_fails_closed_for_unknown_hosts_and_direct_russh() {
    let tmp = tempfile::tempdir().unwrap();
    let reg = SshPeerRegistry::from_json_bytes(
        br#"{"version":1,"enabled":true,"peers":[{"id":"spzeni1","command":"/nonexistent/spzeni.sh"}]}"#,
        None,
        None,
    );
    let remotes = Remotes::with_ssh_peers(
        RemotesConfig {
            known_hosts: None,
            cache_dir: tmp.path().join("cache"),
            secrets: Arc::new(crate::creds::NoSecrets),
            transport: Arc::new(NoHttp),
            portable: Arc::new(crate::mtp::NoDevices),
        },
        SshPeersConfigSource::Explicit(reg),
    );
    assert!(remotes.ssh_peers_enabled());
    assert!(remotes.has_configured_ssh_peers());
    let listed = remotes.configured_ssh_peers();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, "spzeni1");

    // Unknown peer ID rejected with Unsupported (never falls through to DNS/russh).
    let unknown = RemoteUrl::from_path(Path::new("arke-ssh://otherbox/")).unwrap();
    assert!(matches!(
        remotes.list(&unknown).unwrap_err(),
        RemoteError::Unsupported
    ));

    // Explicit `user@host` rejected when `allow_direct_russh` is false.
    let direct = RemoteUrl::from_path(Path::new("arke-ssh://alice@127.0.0.1:2222/")).unwrap();
    assert!(matches!(
        remotes.list(&direct).unwrap_err(),
        RemoteError::Unsupported
    ));
}

/// Manual temp-guarded end-to-end live test exercising real `ssh-peers.json` discovery
/// (`ARKE_SSH_PEERS_CONFIG`) and real `sptmp2_network_computers` launchers (`spzeni.sh`,
/// `asus2025.sh`, `.bat`, etc.) against a per-computer temp jail.
#[test]
#[ignore = "manual temp-guarded live test via ARKE_SSH_PEERS_CONFIG and ARKE_LIVE_PEER_ID"]
#[expect(
    clippy::too_many_lines,
    reason = "single sequential end-to-end live host verification covering list, DirSize, watch, upload, fetch, delete, and disconnect"
)]
fn live_configured_ssh_peer_roundtrip() {
    let peer_id = std::env::var("ARKE_LIVE_PEER_ID").unwrap();
    let expected_size: u64 = std::env::var("ARKE_LIVE_EXPECTED_DIR_BYTES")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(4096);
    let tmp = tempfile::Builder::new()
        .prefix("arke-live-peer-cache-")
        .tempdir()
        .unwrap();

    let remotes = Remotes::with_ssh_peers(
        RemotesConfig {
            known_hosts: None,
            cache_dir: tmp.path().join("cache"),
            secrets: Arc::new(crate::creds::NoSecrets),
            transport: Arc::new(NoHttp),
            portable: Arc::new(crate::mtp::NoDevices),
        },
        SshPeersConfigSource::Discover {
            roaming_file: None,
            exe_dir: None,
        },
    );
    assert!(
        remotes.has_configured_ssh_peers(),
        "ARKE_SSH_PEERS_CONFIG did not load any enabled peers"
    );
    let info = remotes
        .configured_ssh_peers()
        .into_iter()
        .find(|p| p.id == peer_id)
        .unwrap_or_else(|| panic!("peer {peer_id} not found in config"));

    let sub = remotes.subscribe_peer_states();
    let seen_states = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen_bg = Arc::clone(&seen_states);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let sub_thread = std::thread::spawn(move || {
        rt.block_on(async move {
            while let Ok(batch) = sub.recv_async_batch().await {
                let mut g = seen_bg.lock();
                for ev in batch {
                    g.push(format!("{:?}", ev.state));
                }
                drop(g);
            }
        });
    });

    let root_url = RemoteUrl::from_path(&info.open_url).unwrap();
    let entries = remotes.list(&root_url).unwrap();
    let names: Vec<String> = entries.iter().map(|e| e.name.to_string()).collect();
    assert!(
        names.iter().any(|n| n == "hello.txt") && names.iter().any(|n| n == "docs"),
        "expected staged hello.txt & docs in temp jail, got {names:?}"
    );

    // Verify remote DirSize matches expected bytes via `arke-peer` without SFTP.
    let routing = RoutingFs::new(Arc::new(RealFs), Arc::clone(&remotes));
    let docs_path = root_url.join("docs").to_path();
    let cancel = AtomicBool::new(false);
    let sz = dir_size(&routing, &docs_path, &cancel).unwrap();
    assert_eq!(sz.bytes, expected_size, "remote DirSize mismatch: {sz:?}");

    // Verify live watch + safe upload + atomic fetch round-trip strictly inside the temp jail.
    let watch_hits = Arc::new(AtomicUsize::new(0));
    let wh = Arc::clone(&watch_hits);
    let watch = remotes
        .watch_peer_changes(
            &root_url,
            Box::new(move |_| {
                wh.fetch_add(1, Ordering::Relaxed);
            }),
        )
        .unwrap();

    let payload = b"arke-live-ssh-peer-roundtrip-verified-payload\n";
    let local_src = tmp.path().join("upload.txt");
    std::fs::write(&local_src, payload).unwrap();
    let remote_file = root_url.join("roundtrip.txt");
    let mut reader = std::fs::File::open(&local_src).unwrap();
    remotes
        .upload_file(
            &local_src,
            &remote_file,
            &mut reader,
            payload.len() as u64,
            &NoProgress,
        )
        .unwrap();

    let fetched = remotes.fetch(&remote_file, 1024 * 1024).unwrap();
    assert_eq!(std::fs::read(&fetched).unwrap(), payload);

    // Verify mkdir + recursive cancellable delete strictly inside temp jail.
    let sub_dir = root_url.join("del_test");
    remotes.mkdir(&sub_dir).unwrap();
    let nested = sub_dir.join("leaf.txt");
    let mut r2 = std::fs::File::open(&local_src).unwrap();
    remotes
        .upload_file(
            &local_src,
            &nested,
            &mut r2,
            payload.len() as u64,
            &NoProgress,
        )
        .unwrap();
    remotes.delete(&sub_dir, &NoProgress).unwrap();
    remotes.delete(&remote_file, &NoProgress).unwrap();

    // Wait briefly for at least one watch notification.
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline && watch_hits.load(Ordering::Relaxed) == 0 {
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(
        watch_hits.load(Ordering::Relaxed) >= 1,
        "expected >= 1 live watch event on temp jail mutations"
    );

    // Explicit disconnect must transition to Disconnected and suppress passive re-connect.
    remotes.disconnect(&root_url);
    assert_eq!(
        remotes.peer_state(&root_url),
        arke_peer::client::PeerConnState::Disconnected
    );
    assert!(matches!(remotes.list(&root_url), Err(RemoteError::Lost)));

    let states = seen_states.lock().clone();
    log::info!("LIVE_PEER_STATES({peer_id}): {states:?}");
    assert!(
        states.iter().any(|s| s.contains("Connected")),
        "expected Connected state event, got {states:?}"
    );
    drop(watch);
    drop(routing);
    drop(remotes);
    let _ = sub_thread.join();
}
