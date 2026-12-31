// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! GPUI tests for opt-in SSH Peers configured via `ssh-peers.json`:
//! - Strict disabled-by-default zero-UI guarantee (no sidebar section, no layout-editor item,
//!   no Add Network Location SSH Peer chip, no background task).
//! - Enabled `ssh-peers.json`: `SSH Peers` sidebar section directly below `Network`, omitting
//!   disabled peers, collapsing cleanly, ID-bounded active highlight (`sp` vs `spzeni1`),
//!   friendly peer labels in tabs/breadcrumbs/error pages, right-click context menu, and
//!   real `arke-ssh://` browsing + folder sizes + split pane docking.

use gpui::{Bounds, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, Pixels, px};
use rust_i18n::t;

use super::screen::{self, Screen};
use super::*;
use crate::net_dialog::NetDialogKind;
use crate::settings::{SettingsStore, SidebarSection};
use crate::ssh_peers::{PeerStatus, SshPeersStore};
use arke_remote::testing::{PASSWORD, USER, serve_sftp};
use arke_remote::{SshPeerRegistry, SshPeersConfigSource};

fn temp_dir(tag: &str) -> (PathBuf, tempfile::TempDir) {
    let guard = tempfile::Builder::new()
        .prefix(&format!("arke-app-ssh-peers-{tag}-"))
        .tempdir()
        .unwrap();
    (guard.path().to_path_buf(), guard)
}

fn setup_with_ssh_peers<'a>(
    cx: &'a mut TestAppContext,
    fs: Arc<FakeFs>,
    start: &str,
    source: SshPeersConfigSource,
    cache_dir: PathBuf,
) -> (
    Entity<Workspace>,
    Arc<arke_remote::Remotes>,
    &'a mut VisualTestContext,
) {
    arke_core::fs::mark_ui_thread();
    rust_i18n::set_locale("en");
    cx.executor().allow_parking();
    let remotes = crate::remote_shell::test_remotes_with_ssh_peers(source, cache_dir);
    cx.update(|cx| {
        crate::commands::init(&SettingsStore::global(cx), cx);
        SshPeersStore::init(&remotes, cx);
    });
    let services = Services {
        fs: Arc::new(arke_remote::RoutingFs::new(fs, Arc::clone(&remotes))),
        shell: Arc::new(crate::remote_shell::RemoteShell::new(
            Arc::new(FakeShell::default()),
            Arc::clone(&remotes),
        )),
        remotes: Arc::clone(&remotes),
    };
    let start = PathBuf::from(start);
    let (ws, cx) = cx.add_window_view(move |window, cx| {
        Workspace::new(
            services,
            start,
            false,
            None,
            None,
            Instant::now(),
            window,
            cx,
        )
    });
    (ws, remotes, cx)
}

fn refresh(cx: &mut VisualTestContext) {
    for _ in 0..3 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
}

fn drawn(cx: &mut VisualTestContext, selector: &str) -> bool {
    let id: &'static str = Box::leak(selector.to_owned().into_boxed_str());
    cx.debug_bounds(id).is_some()
}

fn bounds(cx: &mut VisualTestContext, selector: &str) -> Bounds<Pixels> {
    let id: &'static str = Box::leak(selector.to_owned().into_boxed_str());
    cx.debug_bounds(id)
        .unwrap_or_else(|| panic!("{selector} is drawn"))
}

fn click(cx: &mut VisualTestContext, at: gpui::Point<Pixels>, button: MouseButton) {
    cx.simulate_event(MouseDownEvent {
        button,
        position: at,
        modifiers: Modifiers::none(),
        click_count: 1,
        first_mouse: false,
    });
    cx.simulate_event(MouseUpEvent {
        button,
        position: at,
        modifiers: Modifiers::none(),
        click_count: 1,
    });
    cx.run_until_parked();
    refresh(cx);
}

/// Out of the box (no `ssh-peers.json`), zero SSH-peer UI is rendered anywhere:
/// no sidebar section, no layout-editor item, and no SSH Peer chip in Add Network Location.
#[gpui::test]
fn ssh_peers_disabled_by_default_shows_zero_ui(cx: &mut TestAppContext) {
    let (cache, _cache) = temp_dir("disabled-cache");
    let fs = FakeFs::new();
    fs.insert_dir(r"C:\o", vec![file("local.txt", 1)]);
    let (ws, _remotes, cx) =
        setup_with_ssh_peers(cx, fs, r"C:\o", SshPeersConfigSource::Disabled, cache);
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "load local", loaded(r"C:\o"));
    cx.simulate_resize(gpui::size(px(1200.), px(900.)));
    screen::connect(cx);
    refresh(cx);

    let enabled = cx.update(|_, cx| crate::ssh_peers::is_enabled(cx));
    assert!(!enabled, "SSH Peers must be disabled by default");
    assert!(
        !drawn(cx, "ssh-peers-header"),
        "SSH Peers sidebar section must not render when disabled"
    );

    // Add Network Location dialog must NOT offer SSH Peer (only SFTP / WebDAV).
    cx.update(|window, cx| {
        ws.update(cx, |ws, cx| {
            ws.open_net_dialog(NetDialogKind::Map { letters: vec!['Z'] }, None, window, cx);
        });
    });
    refresh(cx);
    let screen = Screen::read(cx);
    let labels: Vec<String> = screen
        .with_role("Button")
        .chain(screen.with_role("RadioButton"))
        .map(|n| n.label().to_owned())
        .collect();
    assert!(
        labels.iter().all(|l| !l.contains("SSH Peer")),
        "Add Network Location must not offer SSH Peer: {labels:?}"
    );

    // Even if `settings.json` retains a stale `hidden_sections: ["ssh_peers"]` from a prior run,
    // layout helpers and Settings › Appearance › Layout must completely ignore it while disabled.
    let mut stale = crate::settings::Settings::default();
    stale
        .hidden_sections
        .push(crate::settings::SidebarSection::SshPeers);
    assert!(
        crate::layout::active_hidden_items(crate::layout::Area::Sidebar, &stale, false).is_empty(),
        "stale hidden ssh_peers must not leak into Settings hidden tray when disabled"
    );
    assert!(
        crate::layout::is_builtin_for(crate::layout::Area::Sidebar, &stale, false),
        "stale hidden ssh_peers must not trigger Reset sidebar sections when disabled"
    );
    assert!(
        crate::layout::is_all_builtin_for(&stale, false),
        "stale hidden ssh_peers must not trigger Reset layout when disabled"
    );
}

/// With an explicit `ssh-peers.json`, `SSH Peers` renders directly below `Network`, omits
/// disabled peers, starts idle without auto-connecting, collapses cleanly, preserves
/// ID-bounded active highlighting (`sp` vs `spzeni1`), displays friendly labels, and opens
/// the peer right-click context menu.
#[gpui::test]
#[expect(
    clippy::too_many_lines,
    reason = "end-to-end verification of SSH Peers section layout, nesting, labels, highlight, menu, and collapse"
)]
fn ssh_peers_sidebar_section_labels_highlight_and_context_menu(cx: &mut TestAppContext) {
    let (tmp, _tmp) = temp_dir("enabled");
    let cfg_path = tmp.join("ssh-peers.json");
    let launcher = tmp.join("stub-launcher.sh");
    std::fs::write(&launcher, "#!/bin/sh\nexit 1\n").unwrap();
    let cfg = serde_json::json!({
        "version": 1,
        "enabled": true,
        "peers": [
            {
                "id": "sp",
                "label": "Short Peer",
                "enabled": true,
                "command": launcher.to_string_lossy()
            },
            {
                "id": "spzeni1",
                "label": "Linux Workstation",
                "enabled": true,
                "command": launcher.to_string_lossy(),
                "start_path": "/home"
            },
            {
                "id": "hidden-host",
                "label": "Disabled Host",
                "enabled": false,
                "command": launcher.to_string_lossy()
            }
        ]
    });
    let cfg_bytes = serde_json::to_vec_pretty(&cfg).unwrap();
    std::fs::write(&cfg_path, &cfg_bytes).unwrap();
    let registry = SshPeerRegistry::from_json_bytes(&cfg_bytes, Some(cfg_path), None);

    let fs = FakeFs::new();
    fs.insert_dir(r"C:\o", vec![file("local.txt", 1)]);
    let (ws, _remotes, cx) = setup_with_ssh_peers(
        cx,
        fs,
        r"C:\o",
        SshPeersConfigSource::Explicit(registry),
        tmp.join("cache"),
    );
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "load local", loaded(r"C:\o"));
    cx.simulate_resize(gpui::size(px(1200.), px(900.)));
    screen::connect(cx);
    refresh(cx);

    assert!(cx.update(|_, cx| crate::ssh_peers::is_enabled(cx)));
    assert!(drawn(cx, "network-header"), "Network header drawn");
    assert!(drawn(cx, "ssh-peers-header"), "SSH Peers header drawn");
    assert!(
        bounds(cx, "ssh-peers-header").top() > bounds(cx, "network-header").top(),
        "SSH Peers section must sit below Network"
    );
    assert!(drawn(cx, "ssh-peer-row-sp"), "enabled peer sp drawn");
    assert!(
        drawn(cx, "ssh-peer-row-spzeni1"),
        "enabled peer spzeni1 drawn"
    );
    assert!(
        !drawn(cx, "ssh-peer-row-hidden-host"),
        "disabled peer must be omitted from sidebar"
    );
    assert!(
        drawn(cx, "chev-0-arke-ssh://sp"),
        "SSH peer row must render an expand chevron like Network drives"
    );
    assert!(
        drawn(cx, "chev-0-arke-ssh://spzeni1/home"),
        "SSH peer row with start_path must render an expand chevron"
    );
    // Peer icon sits indented past the chevron (nested under the SSH Peers heading like Z: under Network).
    let header_icon = bounds(cx, "ssh-peers-header-icon");
    let peer_icon = bounds(cx, "ssh-peer-icon-sp");
    assert!(
        peer_icon.left() > header_icon.left() + px(12.),
        "SSH peer entry icon must be nested past the chevron under SSH Peers: header={header_icon:?} peer={peer_icon:?}"
    );

    // Lazy connection invariant: both peers start Idle with zero auto-connect on startup.
    let statuses: Vec<PeerStatus> = cx.update(|_, cx| {
        SshPeersStore::try_global(cx)
            .unwrap()
            .read(cx)
            .peers()
            .iter()
            .map(|p| p.status.clone())
            .collect()
    });
    assert_eq!(statuses, vec![PeerStatus::Idle, PeerStatus::Idle]);

    // Prefix-boundary active highlight helper: `spzeni1` path must NOT match `sp`.
    let (sp_match, spzeni_match) = cx.update(|_, cx| {
        let store = SshPeersStore::try_global(cx).unwrap();
        let guard = store.read(cx);
        let sp = guard.peer("sp").unwrap();
        let spzeni = guard.peer("spzeni1").unwrap();
        let target = Path::new("arke-ssh://spzeni1/home/notes");
        (
            crate::ssh_peers::path_in_peer(target, &sp.root_key),
            crate::ssh_peers::path_in_peer(target, &spzeni.root_key),
        )
    });
    assert!(!sp_match, "peer 'sp' must not match 'spzeni1'");
    assert!(spzeni_match, "peer 'spzeni1' must match its own subtree");

    // Friendly label lookup for Explorer breadcrumbs / tabs / error pages.
    let (root_place, sub_place, root_label, sub_label) = view.update(cx, |v, _| {
        (
            v.place_name(Path::new("arke-ssh://spzeni1")),
            v.place_name(Path::new("arke-ssh://spzeni1/home")),
            v.path_label(Path::new("arke-ssh://spzeni1")),
            v.path_label(Path::new("arke-ssh://spzeni1/home")),
        )
    });
    assert_eq!(root_place.as_deref(), Some("Linux Workstation"));
    assert_eq!(sub_place, None);
    assert_eq!(root_label, "Linux Workstation");
    assert_eq!(sub_label, "home");

    // Right-clicking a peer row opens the context menu with Copy address, Reconnect, etc.
    let row_center = bounds(cx, "ssh-peer-row-spzeni1").center();
    click(cx, row_center, MouseButton::Right);
    let menu_screen = Screen::read(cx);
    let menu_items: Vec<String> = menu_screen
        .with_role("MenuItem")
        .map(|n| n.label().to_owned())
        .collect();
    assert!(
        menu_items.iter().any(|m| m == &t!("ssh_peer.copy_address")),
        "context menu must include Copy address: {menu_items:?}"
    );
    assert!(
        menu_items.iter().any(|m| m == &t!("ssh_peer.reconnect")),
        "context menu must include Reconnect: {menu_items:?}"
    );

    // Collapsing the SSH Peers section hides rows and persists in Settings.
    let header_center = bounds(cx, "ssh-peers-header").center();
    click(cx, header_center, MouseButton::Left);
    let is_collapsed = cx.update(|_, cx| {
        SettingsStore::global(cx)
            .read(cx)
            .settings
            .is_collapsed(SidebarSection::SshPeers)
    });
    assert!(is_collapsed, "SSH Peers section collapsed in settings");
    assert!(
        !drawn(cx, "ssh-peer-row-spzeni1"),
        "peer rows hidden while collapsed"
    );
}

/// Real in-process `arke-ssh://` peer session (via `direct_russh_for_tests`) inside a GPUI
/// `Workspace`: navigates to the peer, lists remote files, computes remote folder size through
/// the peer without SFTP, and docks a responsive local pane beside it.
#[gpui::test]
#[expect(
    clippy::too_many_lines,
    reason = "end-to-end in-process russh peer test covering listing, DirSize, split docking, disconnect suppression, and F5 reconnect"
)]
fn ssh_peer_docks_pane_and_computes_folder_sizes(cx: &mut TestAppContext) {
    let (root, _root) = temp_dir("peer-root");
    std::fs::write(root.join("hello.txt"), b"hi").unwrap();
    let sub = root.join("docs");
    std::fs::create_dir(&sub).unwrap();
    std::fs::write(sub.join("notes.bin"), vec![7u8; 4096]).unwrap();
    let port = serve_sftp(root, 9);

    let (cache, _cache) = temp_dir("peer-cache");
    let fs = FakeFs::new();
    fs.insert_dir(r"C:\o", vec![file("local.txt", 1)]);
    let (ws, remotes, cx) = setup_with_ssh_peers(
        cx,
        fs,
        r"C:\o",
        SshPeersConfigSource::Explicit(SshPeerRegistry::direct_russh_for_tests()),
        cache,
    );
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "load local", loaded(r"C:\o"));

    // Trust and authenticate the test russh server on a background thread.
    let url_str = format!("arke-ssh://{USER}@127.0.0.1:{port}");
    let url = arke_core::remote::RemoteUrl::from_path(Path::new(&url_str)).unwrap();
    let sign_remotes = Arc::clone(&remotes);
    std::thread::spawn(move || {
        match sign_remotes.sign_in(&url, Some(PASSWORD.to_owned()), false) {
            Ok(_) => {}
            Err(arke_remote::RemoteError::HostKeyUnknown(key)) => {
                sign_remotes.trust(&key).unwrap();
                sign_remotes
                    .sign_in(&url, Some(PASSWORD.to_owned()), false)
                    .unwrap();
            }
            Err(other) => panic!("sign_in failed: {other}"),
        }
    })
    .join()
    .unwrap();

    // Enable folder size calculation and navigate to the SSH peer root.
    cx.update(|_, cx| {
        SettingsStore::global(cx).update(cx, |s, cx| {
            s.update(|st| st.folder_sizes = true, cx);
        });
    });
    view.update(cx, |v, cx| {
        v.navigate(PathBuf::from(&url_str), NavKind::New, cx);
    });
    wait_until(cx, &view, "ssh peer root listed", loaded(&url_str));
    let mut listed = view.update(cx, |v, _| names(v));
    listed.sort();
    assert_eq!(listed, ["docs", "hello.txt"]);

    // Remote folder size for `docs` is computed via the SSH peer and matches 4096 bytes.
    wait_until(cx, &view, "remote peer folder size computed", |v| {
        v.folder_size("docs")
            == crate::explorer::FolderSize::Known {
                bytes: 4096,
                fresh: true,
            }
    });

    // Dock a second pane beside the SSH peer pane and navigate it independently to local disk.
    view.update(cx, |_, cx| cx.emit(ExplorerEvent::ToggleSplit));
    cx.run_until_parked();
    let panes = ws.update(cx, |ws, _| ws.pane_views());
    assert_eq!(panes.len(), 2);
    panes[1].update(cx, |v, cx| {
        v.navigate(PathBuf::from(r"C:\o"), NavKind::New, cx);
    });
    wait_until(
        cx,
        &panes[1],
        "docked local pane responsive",
        loaded(r"C:\o"),
    );
    assert_eq!(panes[1].update(cx, |v, _| names(v)), ["local.txt"]);

    // Explicit Disconnect suppresses passive spring-loading drag-hover navigation, while
    // deliberate Refresh (`F5`) clears suppression and reconnects cleanly.
    let disconnect_remotes = Arc::clone(&remotes);
    let disconnect_url = arke_core::remote::RemoteUrl::from_path(Path::new(&url_str)).unwrap();
    std::thread::spawn(move || disconnect_remotes.disconnect(&disconnect_url))
        .join()
        .unwrap();
    assert_eq!(
        remotes.peer_state(&arke_core::remote::RemoteUrl::from_path(Path::new(&url_str)).unwrap()),
        arke_remote::PeerConnState::Disconnected
    );

    // Drag-hover spring-loading into an uncached subfolder of the disconnected peer must NOT
    // clear disconnect suppression or wake the peer.
    let docs_url = format!("{url_str}/docs");
    panes[1].update(cx, |v, cx| {
        v.navigate_spring(PathBuf::from(&docs_url), cx);
    });
    cx.run_until_parked();
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        cx.run_until_parked();
        if panes[1].update(cx, |v, _| v.error.is_some()) {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        panes[1].update(cx, |v, _| v.error.is_some()),
        "drag-hover spring-load must not auto-wake an explicitly disconnected SSH peer"
    );
    assert_eq!(
        remotes.peer_state(&arke_core::remote::RemoteUrl::from_path(Path::new(&url_str)).unwrap()),
        arke_remote::PeerConnState::Disconnected,
        "peer must stay Disconnected after drag-hover spring-load"
    );

    // Deliberate F5 Refresh on the pane currently showing the SSH peer (`view`) clears
    // disconnect suppression and reconnects cleanly, and deliberate navigation opens `docs_url`.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.refresh(&crate::explorer::Refresh, window, cx);
        });
    });
    let reconnect_url = arke_core::remote::RemoteUrl::from_path(Path::new(&url_str)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        cx.run_until_parked();
        if matches!(
            remotes.peer_state(&reconnect_url),
            arke_remote::PeerConnState::Connected { .. }
        ) {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        matches!(
            remotes.peer_state(&reconnect_url),
            arke_remote::PeerConnState::Connected { .. }
        ),
        "deliberate F5 Refresh must wake explicitly disconnected SSH peer"
    );
    panes[1].update(cx, |v, cx| {
        v.navigate(PathBuf::from(&docs_url), NavKind::New, cx);
    });
    wait_until(
        cx,
        &panes[1],
        "deliberate navigation opens remote subfolder after wake",
        loaded(&docs_url),
    );
}

/// Expanding an SSH peer row in the sidebar lists its remote subfolders on demand (never before
/// expansion) and shows them nested underneath just like a mapped network drive (`Z:`), including
/// multi-level Windows remote drive trees (`arke-ssh://sb3` -> `C` -> `Users`).
#[gpui::test]
#[expect(
    clippy::too_many_lines,
    reason = "verifies lazy SSH peer expansion across both Unix and multi-level Windows remote drive trees"
)]
fn ssh_peer_sidebar_entry_expands_remote_subfolders(cx: &mut TestAppContext) {
    let (tmp, _tmp) = temp_dir("peer-expand-cfg");
    let cfg_path = tmp.join("ssh-peers.json");
    let launcher = tmp.join("stub-launcher.sh");
    std::fs::write(&launcher, "#!/bin/sh\nexit 1\n").unwrap();
    let cfg = serde_json::json!({
        "version": 1,
        "enabled": true,
        "peers": [
            {
                "id": "remotebox",
                "label": "Remote Box",
                "enabled": true,
                "command": launcher.to_string_lossy()
            },
            {
                "id": "sb3",
                "label": "surfacebook3 (Windows)",
                "enabled": true,
                "command": launcher.to_string_lossy()
            }
        ]
    });
    let cfg_bytes = serde_json::to_vec_pretty(&cfg).unwrap();
    std::fs::write(&cfg_path, &cfg_bytes).unwrap();
    let registry = SshPeerRegistry::from_json_bytes(&cfg_bytes, Some(cfg_path), None);

    arke_core::fs::mark_ui_thread();
    rust_i18n::set_locale("en");
    cx.executor().allow_parking();
    let remotes = crate::remote_shell::test_remotes_with_ssh_peers(
        SshPeersConfigSource::Explicit(registry),
        tmp.join("cache"),
    );
    cx.update(|cx| {
        crate::commands::init(&SettingsStore::global(cx), cx);
        SshPeersStore::init(&remotes, cx);
    });

    let fs = FakeFs::new();
    fs.insert_dir(r"C:\o", vec![file("local.txt", 1)]);
    fs.insert_dir(
        "arke-ssh://remotebox",
        vec![dir("alpha_remote"), file("readme.txt", 2)],
    );
    fs.insert_dir("arke-ssh://remotebox/alpha_remote", vec![dir("nested")]);
    fs.insert_dir("arke-ssh://remotebox/alpha_remote/nested", vec![]);
    fs.insert_dir("arke-ssh://sb3", vec![dir("C")]);
    fs.insert_dir("arke-ssh://sb3/C", vec![dir("Users")]);
    fs.insert_dir("arke-ssh://sb3/C/Users", vec![]);

    let services = Services {
        fs,
        shell: Arc::new(crate::remote_shell::RemoteShell::new(
            Arc::new(FakeShell::default()),
            Arc::clone(&remotes),
        )),
        remotes: Arc::clone(&remotes),
    };
    let start = PathBuf::from(r"C:\o");
    let (ws, cx) = cx.add_window_view(move |window, cx| {
        Workspace::new(
            services,
            start,
            false,
            None,
            None,
            Instant::now(),
            window,
            cx,
        )
    });
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "load local", loaded(r"C:\o"));
    cx.simulate_resize(gpui::size(px(1200.), px(900.)));
    refresh(cx);

    // Before expanding, remote subfolders are not drawn in the sidebar.
    let chev_sel = "chev-0-arke-ssh://remotebox";
    assert!(drawn(cx, chev_sel), "SSH peer expand chevron must be drawn");
    assert!(
        !drawn(cx, "sidebar alpha_remote"),
        "subfolders must not appear before expanding"
    );

    // Click the peer's expand chevron -> remote subfolder `alpha_remote` appears nested below it.
    let chev_center = bounds(cx, chev_sel).center();
    click(cx, chev_center, MouseButton::Left);
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        refresh(cx);
        if drawn(cx, "sidebar alpha_remote") {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        drawn(cx, "sidebar alpha_remote"),
        "expanding SSH peer must display remote subfolder `alpha_remote`"
    );
    assert!(
        bounds(cx, "sidebar alpha_remote").top() > bounds(cx, "ssh-peer-row-remotebox").top(),
        "child folder must appear underneath its parent SSH peer row"
    );

    // Clicking the expanded remote subfolder navigates the active pane to it.
    let sub_center = bounds(cx, "sidebar alpha_remote").center();
    click(cx, sub_center, MouseButton::Left);
    wait_until(
        cx,
        &view,
        "navigate to expanded ssh peer subfolder",
        loaded("arke-ssh://remotebox/alpha_remote"),
    );
    assert_eq!(view.update(cx, |v, _| names(v)), ["nested"]);

    // Expanding a Windows SSH peer (`sb3`) lists drive `C`, and expanding `C` lists `Users`.
    let sb3_chev = bounds(cx, "chev-0-arke-ssh://sb3").center();
    click(cx, sb3_chev, MouseButton::Left);
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        refresh(cx);
        if drawn(cx, "sidebar C") {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        drawn(cx, "sidebar C"),
        "Windows peer root expands to drive C"
    );
    let c_chev = bounds(cx, "chev-1-arke-ssh://sb3/C").center();
    click(cx, c_chev, MouseButton::Left);
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        refresh(cx);
        if drawn(cx, "sidebar Users") {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        drawn(cx, "sidebar Users"),
        "expanding drive C under Windows peer lists Users"
    );
}

/// "Open in Terminal" for `arke-ssh://` paths dispatches through `RemoteShell::open_terminal`
/// into `Shell::open_terminal_command` ONLY when terminal args are configured in `ssh-peers.json`,
/// and stays refused for unconfigured peers and non-SSH remotes.
#[test]
fn ssh_peer_open_in_terminal_dispatches_and_gates_menus() {
    use crate::shell::Shell as _;

    let mb_cmd_json = if cfg!(windows) {
        r"C:\\Tools\\bash.exe"
    } else {
        "/bin/bash"
    };
    let mb_cmd_expected = if cfg!(windows) {
        r"C:\Tools\bash.exe"
    } else {
        "/bin/bash"
    };
    let win_cmd_json = if cfg!(windows) {
        r"C:\\Tools\\asus2025.bat"
    } else {
        "/opt/ssh/asus2025.sh"
    };
    let win_cmd_expected = if cfg!(windows) {
        r"C:\Tools\asus2025.bat"
    } else {
        "/opt/ssh/asus2025.sh"
    };
    let other_cmd_json = if cfg!(windows) {
        r"C:\\Tools\\other.bat"
    } else {
        "/opt/ssh/other.sh"
    };
    let json = format!(
        r#"{{
        "version": 1,
        "enabled": true,
        "default_terminal_args": ["--interactive-cwd-b64", "{{dir_b64}}"],
        "peers": [
            {{
                "id": "macbook2016",
                "label": "macbook2016 (Linux)",
                "command": "{mb_cmd_json}",
                "args": ["/opt/ssh/macbook2016.sh"],
                "peer_binary": "/home/spotco/.local/bin/arke-peer",
                "start_path": "/home/spotco",
                "env": {{ "PYTHONDONTWRITEBYTECODE": "1" }}
            }},
            {{
                "id": "asus2025",
                "label": "asus2025 (Windows)",
                "command": "{win_cmd_json}",
                "peer_binary": "C:/Users/mooto/.local/bin/arke-peer.exe",
                "start_path": "/"
            }},
            {{
                "id": "no-term",
                "label": "No Terminal",
                "command": "{other_cmd_json}",
                "terminal": {{ "enabled": false }}
            }}
        ]
    }}"#
    );
    let reg = SshPeerRegistry::from_json_bytes(json.as_bytes(), None, None);
    let tmp = tempfile::tempdir().unwrap();
    let remotes = crate::remote_shell::test_remotes_with_ssh_peers(
        SshPeersConfigSource::Explicit(reg),
        tmp.path().to_path_buf(),
    );
    let fake = Arc::new(FakeShell::default());
    let inner: Arc<dyn crate::shell::Shell> = fake.clone();
    let shell = crate::remote_shell::RemoteShell::new(inner, Arc::clone(&remotes));

    // Menu gating predicate: true only for peers with terminal enabled.
    assert!(crate::remote_shell::ssh_peer_supports_terminal(
        &remotes,
        Path::new("arke-ssh://macbook2016/home/spotco")
    ));
    assert!(crate::remote_shell::ssh_peer_supports_terminal(
        &remotes,
        Path::new("arke-ssh://asus2025/E/dev")
    ));
    assert!(!crate::remote_shell::ssh_peer_supports_terminal(
        &remotes,
        Path::new("arke-ssh://no-term/home/spotco")
    ));
    assert!(!crate::remote_shell::ssh_peer_supports_terminal(
        &remotes,
        Path::new("sftp://example.com/home/spotco")
    ));

    // Open terminal on Linux peer, Windows peer subfolder, and Windows synthetic drives root.
    shell
        .open_terminal(Path::new("arke-ssh://macbook2016/home/spotco"))
        .unwrap();
    shell
        .open_terminal(Path::new("arke-ssh://asus2025/E/dev"))
        .unwrap();
    shell
        .open_terminal(Path::new("arke-ssh://asus2025/"))
        .unwrap();

    // Unconfigured peer and SFTP stay unsupported.
    assert!(matches!(
        shell.open_terminal(Path::new("arke-ssh://no-term/home/spotco")),
        Err(crate::shell::ShellError::Unsupported)
    ));
    assert!(matches!(
        shell.open_terminal(Path::new("sftp://example.com/home/spotco")),
        Err(crate::shell::ShellError::Unsupported)
    ));

    let calls = fake.terminal_commands.lock().clone();
    assert_eq!(calls.len(), 3);
    assert_eq!(calls[0].title, "macbook2016 (Linux)");
    assert_eq!(calls[0].program, std::ffi::OsString::from(mb_cmd_expected));
    assert_eq!(
        calls[0].args,
        vec![
            std::ffi::OsString::from("/opt/ssh/macbook2016.sh"),
            std::ffi::OsString::from("--interactive-cwd-b64"),
            std::ffi::OsString::from("L2hvbWUvc3BvdGNv"),
        ]
    );
    assert_eq!(
        calls[0].env,
        vec![("PYTHONDONTWRITEBYTECODE".to_owned(), "1".to_owned())]
    );

    assert_eq!(calls[1].title, "asus2025 (Windows)");
    assert_eq!(
        calls[1].program,
        std::ffi::OsString::from(win_cmd_expected)
    );
    assert_eq!(
        calls[1].args,
        vec![
            std::ffi::OsString::from("--interactive-cwd-b64"),
            std::ffi::OsString::from("RTpcZGV2"),
        ]
    );

    // Windows synthetic root `/` omits cwd args so it lands in remote home.
    assert_eq!(calls[2].title, "asus2025 (Windows)");
    assert!(calls[2].args.is_empty());
}
