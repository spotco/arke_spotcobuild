// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! Sidebar `SSH Peers` section (directly below `Network`, strictly omitted unless explicitly
//! configured and enabled in `ssh-peers.json`).
//!
//! Renders expandable peer tree rows nested under `SSH Peers` (matching mapped drives under
//! `Network`, using the network drive icon, never auto-connecting on render, hover, or
//! tab-switch) with live event-pushed connection status indicators, ID-bounded active-pane
//! highlight, drag-and-drop support, keyboard `NavRow` navigation, and a dedicated right-click
//! context menu.

use std::path::Path;
use std::rc::Rc;

use gpui::{
    AnyElement, ClickEvent, Context, MouseButton, MouseDownEvent, Role, SharedString, div,
    prelude::*, svg,
};
use rust_i18n::t;

use super::sections::{section_id, section_rule};
use super::tree::{TreeIcon, child_name, loading_row, row_look, tree_indent, tree_key};
use super::{FileDropTarget as _, Sidebar, SidebarAction, SidebarEvent, SidebarRow, row};
use crate::a11y::A11yExt as _;
use crate::assets::Icon;
use crate::explorer::DropPlace;
use crate::explorer::drop_policy::Role as DropRole;
use crate::settings::SidebarSection;
use crate::ssh_peers::{PeerStatus, SshPeerEntry, SshPeersStore, path_in_peer};
use crate::theme;
use crate::workspace::sidebar_keys::{Expand, NavRow};

impl Sidebar {
    /// Renders the `SSH Peers` section heading and its configured expandable peer rows.
    /// Callers gate this behind `crate::ssh_peers::is_enabled(cx)`.
    pub(super) fn render_ssh_peers(
        &self,
        current: Option<&Path>,
        collapsed: bool,
        rule: bool,
        out: &mut Vec<AnyElement>,
        cx: &mut Context<Self>,
    ) {
        let Some(store) = SshPeersStore::try_global(cx) else {
            return;
        };
        let peers: Vec<SshPeerEntry> = {
            let guard = store.read(cx);
            if !guard.is_active() {
                return;
            }
            guard.peers().to_vec()
        };

        if rule {
            out.push(section_rule(section_id(SidebarSection::SshPeers).0));
        }
        out.push(
            self.section_header(SidebarSection::SshPeers, collapsed, Vec::new(), cx)
                .into_any_element(),
        );
        if collapsed {
            return;
        }
        let start = out.len();
        for peer in peers {
            self.render_ssh_peer_row(peer, current, out, cx);
        }
        self.drop_in(SidebarSection::SshPeers, out, start);
    }

    #[expect(
        clippy::too_many_lines,
        reason = "expandable peer tree row with live status mark, context menu, drag-drop, and recursive children"
    )]
    fn render_ssh_peer_row(
        &self,
        peer: SshPeerEntry,
        current: Option<&Path>,
        out: &mut Vec<AnyElement>,
        cx: &mut Context<Self>,
    ) {
        let path = peer.open_url.as_path();
        let expanded = self.tree.is_open(path, false);
        let cue = self
            .tree
            .cue_of(path, false)
            .filter(|cue| cue.live_at(std::time::Instant::now()))
            .map(crate::motion::Cue::serial);
        let children = self.tree.children(path).cloned();
        // Lazy connect: keep the expand chevron visible until explicitly listed empty.
        let leaf =
            matches!(&children, Some(Some(list)) if list.is_empty()) || self.tree.is_leaf(path);

        let open_key = arke_core::path::key(path);
        let in_peer = current.is_some_and(|p| path_in_peer(p, &peer.root_key));
        let exact_root = current.is_some_and(|p| {
            let ck = arke_core::path::key(p);
            ck == peer.root_key || ck == open_key
        });
        let under_open_subtree = current.is_some_and(|p| {
            let ck = arke_core::path::key(p);
            ck != open_key && path_in_peer(p, &open_key)
        });
        // When expanded into a child folder, let that child row carry the active highlight instead
        // of double-highlighting the parent peer row (matching `Z:` under Network).
        let here = exact_root || (in_peer && (!expanded || !under_open_subtree));
        let is_error = matches!(peer.status, PeerStatus::Error(_));
        let key = tree_key(false, 0, path);
        if !here
            && let Some(current) = current
            && path_in_peer(current, &open_key)
        {
            self.keys.note_ancestor(path.components().count(), &key);
        }

        let selector_id = peer.id.clone();
        let icon_selector_id = peer.id.clone();
        let spoken = spoken_peer_label(&peer);
        let tip = peer_tooltip(&peer);
        let status_el = peer_status_mark(&peer.status);

        let shared: Rc<Path> = Rc::from(path);
        let open_left = Rc::clone(&shared);
        let open_mid = Rc::clone(&shared);
        let open_key_rc = Rc::clone(&shared);
        let expand_rc = Rc::clone(&shared);
        let drop_url = Rc::clone(&shared);
        let peer_for_menu = peer.clone();
        let peer_for_key_menu = peer.clone();

        let item = div()
            .id(key.clone())
            .debug_selector(move || format!("ssh-peer-row-{selector_id}"))
            .a11y_lazy(Role::TreeItem, move || spoken)
            .aria_level(0)
            .a11y_tree_row(expanded.then_some(&key), None)
            .when(here, |d| d.aria_selected(true))
            .when(!leaf, |d| d.aria_expanded(expanded))
            .relative()
            .flex()
            .flex_none()
            .h(theme::h_row_side())
            .items_center()
            .gap(theme::s_4())
            .pl(theme::s_4())
            .pr(theme::s_8())
            .rounded(theme::r_8())
            .cursor_pointer()
            .when(here && (!exact_root || !self.places_glide.moving()), |d| {
                d.bg(theme::selection())
            })
            .when(!here, |d| d.hover(|s| s.bg(theme::wash())))
            .when(exact_root, |d| d.child(self.places_glide.mark(row_look())))
            .child(Self::tree_chevron(
                Rc::clone(&shared),
                0,
                false,
                expanded,
                leaf,
                cue,
                cx,
            ))
            .child(
                div()
                    .debug_selector(move || format!("ssh-peer-icon-{icon_selector_id}"))
                    .flex_none()
                    .child(crate::assets::place_visual(
                        &peer.root_url,
                        Icon::NetDrive,
                        theme::icon(),
                        if here {
                            theme::text()
                        } else {
                            theme::text_muted()
                        },
                    )),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(theme::fs_14())
                    .text_color(if is_error {
                        theme::text_muted()
                    } else {
                        theme::text()
                    })
                    .child(peer.label.clone()),
            )
            .when_some(status_el, gpui::ParentElement::child)
            .with_file_drop(
                DropPlace::folder(
                    drop_url,
                    // `DropRole::Tile` accepts deliberate file drops without spring-loading on
                    // hover, so dragging files over an idle/disconnected SSH peer never auto-wakes.
                    DropRole::Tile,
                    crate::spring::Target::Workspace(self.workspace.clone()),
                ),
                cx,
            )
            .on_click(
                cx.listener(move |_, e: &ClickEvent, _, cx| match e.click_count() {
                    0 | 1 => cx.emit(SidebarEvent::Open {
                        path: open_left.to_path_buf(),
                        modifiers: e.modifiers(),
                    }),
                    2 if !leaf && !e.modifiers().control => {
                        cx.emit(SidebarEvent::ToggleFolder {
                            path: open_left.to_path_buf(),
                            favorite: false,
                        });
                    }
                    _ => {}
                }),
            )
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(move |_, e: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    cx.emit(SidebarEvent::OpenMiddle {
                        path: open_mid.to_path_buf(),
                        modifiers: e.modifiers,
                    });
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |_, e: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    cx.emit(SidebarEvent::OpenMenu {
                        position: e.position,
                        items: ssh_peer_menu(&peer_for_menu),
                    });
                }),
            )
            .tooltip(crate::workspace::tooltip(tip));

        let row_el = self
            .nav_row(
                item,
                key.clone(),
                here,
                move || {
                    let nav_open = Rc::clone(&open_key_rc);
                    let at = Rc::clone(&expand_rc);
                    NavRow {
                        depth: 1,
                        expanded: (!leaf).then_some(expanded),
                        open: Rc::new(move |this, window, cx| {
                            this.allow_ssh_peer_connect(&nav_open);
                            this.open_clicked(
                                nav_open.to_path_buf(),
                                gpui::Modifiers::default(),
                                window,
                                cx,
                            );
                        }),
                        expand: (!leaf).then(|| -> Expand {
                            Rc::new(move |this, want, cx| {
                                if this.sidebar.read(cx).tree.is_open(&at, false) != want {
                                    if want {
                                        this.allow_ssh_peer_connect(&at);
                                    }
                                    this.toggle_expand(at.to_path_buf(), false, cx);
                                }
                            })
                        }),
                        menu: Some(Rc::new(move |_, _| ssh_peer_menu(&peer_for_key_menu))),
                        pin: None,
                        section: None,
                    }
                },
                self.workspace.clone(),
            )
            .into_any_element();

        out.push(row_el);
        if !expanded {
            return;
        }
        let start = out.len();
        match children {
            Some(Some(list)) => {
                for child in list.iter() {
                    self.render_tree(
                        child,
                        child_name(child),
                        None,
                        TreeIcon::Folder,
                        1,
                        Some(&key),
                        current,
                        false,
                        out,
                        cx,
                    );
                }
            }
            _ => out.push(loading_row(tree_indent() + theme::s_32())),
        }
        if let Some(cue) = self.tree.cue_of(path, false)
            && let Some(t) = self.cue_progress(cue)
        {
            let rows: Vec<AnyElement> = out.drain(start..).collect();
            out.extend(crate::motion::drop_in(rows, t));
        }
    }
}

/// Trailing live status indicator for a peer row (strictly `theme::*` tokens; zero clutter at rest).
fn peer_status_mark(status: &PeerStatus) -> Option<AnyElement> {
    match status {
        PeerStatus::Idle => None,
        PeerStatus::Waking { .. }
        | PeerStatus::Connecting { .. }
        | PeerStatus::Reconnecting { .. } => Some(
            svg()
                .path(Icon::Refresh.path())
                .flex_none()
                .size(theme::icon_sm())
                .text_color(theme::signal())
                .into_any_element(),
        ),
        PeerStatus::Connected { .. } => Some(
            div()
                .flex_none()
                .size(theme::s_6())
                .rounded(theme::R_FULL)
                .bg(theme::synced())
                .into_any_element(),
        ),
        PeerStatus::Error(_) => Some(
            svg()
                .path(Icon::Warning.path())
                .flex_none()
                .size(theme::icon_sm())
                .text_color(theme::danger())
                .into_any_element(),
        ),
    }
}

fn peer_tooltip(peer: &SshPeerEntry) -> SharedString {
    let status_line = match &peer.status {
        PeerStatus::Idle => t!("ssh_peer.status_idle").into_owned(),
        PeerStatus::Waking { detail: Some(d) } => format!("{}\n{d}", t!("ssh_peer.status_waking")),
        PeerStatus::Waking { detail: None } => t!("ssh_peer.status_waking").into_owned(),
        PeerStatus::Connecting { detail: Some(d) } => {
            format!("{}\n{d}", t!("ssh_peer.status_connecting"))
        }
        PeerStatus::Connecting { detail: None } => t!("ssh_peer.status_connecting").into_owned(),
        PeerStatus::Connected {
            remote_os: Some(os),
        } => {
            format!("{} ({os})", t!("ssh_peer.status_connected"))
        }
        PeerStatus::Connected { remote_os: None } => t!("ssh_peer.status_connected").into_owned(),
        PeerStatus::Reconnecting { detail: Some(d) } => {
            format!("{}\n{d}", t!("ssh_peer.status_reconnecting"))
        }
        PeerStatus::Reconnecting { detail: None } => {
            t!("ssh_peer.status_reconnecting").into_owned()
        }
        PeerStatus::Error(msg) => format!("{msg}\n{}", t!("ssh_peer.status_error_hint")),
    };
    SharedString::from(format!("{}\n{status_line}", peer.endpoint))
}

fn spoken_peer_label(peer: &SshPeerEntry) -> String {
    match &peer.status {
        PeerStatus::Idle => peer.label.clone(),
        PeerStatus::Waking { .. } => format!("{}, {}", peer.label, t!("ssh_peer.status_waking")),
        PeerStatus::Connecting { .. } => {
            format!("{}, {}", peer.label, t!("ssh_peer.status_connecting"))
        }
        PeerStatus::Connected { .. } => {
            format!("{}, {}", peer.label, t!("ssh_peer.status_connected"))
        }
        PeerStatus::Reconnecting { .. } => {
            format!("{}, {}", peer.label, t!("ssh_peer.status_reconnecting"))
        }
        PeerStatus::Error(msg) => format!("{}, {msg}", peer.label),
    }
}

/// Dedicated right-click context menu for an SSH peer row (opens via `SidebarMenu`, never shell
/// `PlaceMenu`).
pub(super) fn ssh_peer_menu(peer: &SshPeerEntry) -> Vec<SidebarRow> {
    let mut items = vec![
        row(
            t!("sidebar.open_in_new_tab"),
            SidebarAction::OpenInNewTab(peer.open_url.clone()),
        ),
        row(
            t!("menu.open_in_split"),
            SidebarAction::OpenInSplit(peer.open_url.clone()),
        ),
        row(
            t!("menu.open_new_window"),
            SidebarAction::OpenInNewWindow(peer.open_url.clone()),
        ),
    ];
    if peer.supports_terminal {
        items.push(row(
            t!("menu.open_terminal"),
            SidebarAction::OpenTerminal(peer.open_url.clone()),
        ));
    }
    items.push(row(
        t!("ssh_peer.reconnect"),
        SidebarAction::SshPeerReconnect(peer.id.clone()),
    ));
    if peer.status.is_active_or_connecting() {
        items.push(row(
            t!("ssh_peer.disconnect"),
            SidebarAction::SshPeerDisconnect(peer.id.clone()),
        ));
    }
    items.push(row(
        t!("ssh_peer.copy_address"),
        SidebarAction::SshPeerCopyAddress(peer.open_url.clone()),
    ));
    items
}
