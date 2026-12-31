// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! Sidebar `SSH Peers` section (directly below `Network`, strictly omitted unless explicitly
//! configured and enabled in `ssh-peers.json`).
//!
//! Renders flat peer rows (never auto-connecting on render, hover, or tab-switch) with live
//! event-pushed connection status indicators, ID-bounded active-pane highlight, drag-and-drop
//! support, keyboard `NavRow` navigation, and a dedicated right-click context menu.

use std::path::Path;
use std::rc::Rc;

use gpui::{
    AnyElement, ClickEvent, Context, MouseButton, MouseDownEvent, Role, SharedString, div,
    prelude::*, svg,
};
use rust_i18n::t;

use super::sections::{section_id, section_rule};
use super::tree::row_look;
use super::{FileDropTarget as _, Sidebar, SidebarAction, SidebarEvent, SidebarRow, row};
use crate::a11y::A11yExt as _;
use crate::assets::Icon;
use crate::explorer::DropPlace;
use crate::explorer::drop_policy::Role as DropRole;
use crate::settings::SidebarSection;
use crate::ssh_peers::{PeerStatus, SshPeerEntry, SshPeersStore, path_in_peer};
use crate::theme;
use crate::workspace::sidebar_keys::NavRow;

impl Sidebar {
    /// Renders the `SSH Peers` section heading and its configured peer rows.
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
            out.push(self.render_ssh_peer_row(peer, current, cx));
        }
        self.drop_in(SidebarSection::SshPeers, out, start);
    }

    fn render_ssh_peer_row(
        &self,
        peer: SshPeerEntry,
        current: Option<&Path>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let in_peer = current.is_some_and(|p| path_in_peer(p, &peer.root_key));
        let exact_root = current.is_some_and(|p| {
            let ck = arke_core::path::key(p);
            ck == peer.root_key || ck == arke_core::path::key(&peer.open_url)
        });
        let is_error = matches!(peer.status, PeerStatus::Error(_));
        let row_id = SharedString::from(format!("ssh-peer-{}", peer.id));
        let selector_id = peer.id.clone();
        let spoken = spoken_peer_label(&peer);
        let tip = peer_tooltip(&peer);
        let status_el = peer_status_mark(&peer.status);

        let open_left = peer.open_url.clone();
        let open_mid = peer.open_url.clone();
        let open_key = peer.open_url.clone();
        let drop_url = peer.open_url.clone();
        let peer_for_menu = peer.clone();
        let peer_for_key_menu = peer.clone();

        let item = div()
            .id(row_id.clone())
            .debug_selector(move || format!("ssh-peer-row-{selector_id}"))
            .a11y_lazy(Role::TreeItem, move || spoken.clone())
            .aria_level(1)
            .aria_selected(in_peer)
            .relative()
            .flex()
            .flex_none()
            .h(theme::h_row_side())
            .items_center()
            .gap(theme::s_8())
            .px(theme::s_8())
            .rounded(theme::r_8())
            .cursor_pointer()
            .when(
                in_peer && (!exact_root || !self.places_glide.moving()),
                |d| d.bg(theme::selection()),
            )
            .when(!in_peer, |d| d.hover(|s| s.bg(theme::wash())))
            .when(exact_root, |d| d.child(self.places_glide.mark(row_look())))
            .child(
                svg()
                    .path(Icon::Link.path())
                    .flex_none()
                    .size(theme::icon())
                    .text_color(if in_peer {
                        theme::text()
                    } else {
                        theme::text_muted()
                    }),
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
            .when_some(status_el, |d, mark| d.child(mark))
            .with_file_drop(
                DropPlace::folder(
                    Rc::from(drop_url.as_path()),
                    // `DropRole::Tile` accepts deliberate file drops without spring-loading on
                    // hover, so dragging files over an idle/disconnected SSH peer never auto-wakes.
                    DropRole::Tile,
                    crate::spring::Target::Workspace(self.workspace.clone()),
                ),
                cx,
            )
            .on_click(cx.listener(move |_, e: &ClickEvent, _, cx| {
                cx.emit(SidebarEvent::Open {
                    path: open_left.clone(),
                    modifiers: e.modifiers(),
                });
            }))
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(move |_, e: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    cx.emit(SidebarEvent::OpenMiddle {
                        path: open_mid.clone(),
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

        let nav_open = open_key;
        self.nav_row(
            item,
            row_id,
            in_peer,
            move || NavRow {
                depth: 0,
                expanded: None,
                open: Rc::new(move |this, window, cx| {
                    this.allow_ssh_peer_connect(&nav_open);
                    this.open_clicked(nav_open.clone(), gpui::Modifiers::default(), window, cx);
                }),
                expand: None,
                menu: Some(Rc::new(move |_, _| ssh_peer_menu(&peer_for_key_menu))),
                pin: None,
                section: None,
            },
            self.workspace.clone(),
        )
        .into_any_element()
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
        row(
            t!("ssh_peer.reconnect"),
            SidebarAction::SshPeerReconnect(peer.id.clone()),
        ),
    ];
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
