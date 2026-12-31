// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! Reactive UI store for opt-in SSH peers configured in non-git-tracked `ssh-peers.json`.
//!
//! Strict disabled-by-default invariant:
//! - When `ssh-peers.json` is absent, disabled, invalid, or lists zero enabled peers,
//!   [`SshPeersStore::is_active`] is `false`, zero background tasks are spawned, and zero UI
//!   elements are drawn anywhere in Arke.
//! - When enabled, [`SshPeersStore`] holds an immutable list of configured peer entries plus
//!   live connection status updated via event push from [`arke_remote::Remotes`] (zero polling).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use arke_remote::{ConfiguredPeerInfo, PeerConnState, PeerOs, PeerStateEvent, Remotes};
use gpui::{App, AppContext as _, Entity, Global, Task};

/// Live UI projection of a peer's transport state.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum PeerStatus {
    /// Not connected (idle or explicitly disconnected by user).
    #[default]
    Idle,
    /// Wake-on-LAN / readiness wait in progress before SSH accepts connections.
    Waking { detail: Option<String> },
    /// Opening SSH session and completing `ARKEP001` handshake.
    Connecting { detail: Option<String> },
    /// Active multiplexed `arke-peer` session.
    Connected { remote_os: Option<String> },
    /// Re-establishing a dropped session and resynchronizing watches.
    Reconnecting { detail: Option<String> },
    /// Last connection attempt failed.
    Error(String),
}

impl PeerStatus {
    fn from_conn_state(state: PeerConnState) -> Self {
        match state {
            PeerConnState::Disconnected => Self::Idle,
            PeerConnState::Connecting { detail, .. } => {
                if detail
                    .as_deref()
                    .is_some_and(|d| d.to_ascii_lowercase().contains("wak"))
                {
                    Self::Waking { detail }
                } else {
                    Self::Connecting { detail }
                }
            }
            PeerConnState::Connected { os, .. } => {
                let name = match os {
                    PeerOs::Linux => "Linux",
                    PeerOs::Windows => "Windows",
                    PeerOs::MacOs => "macOS",
                    PeerOs::Other => "Remote",
                };
                Self::Connected {
                    remote_os: Some(name.to_owned()),
                }
            }
            PeerConnState::Reconnecting { detail, .. } => Self::Reconnecting { detail },
            PeerConnState::Error { message, .. } => Self::Error(message),
        }
    }

    /// Whether the peer is currently connected or actively establishing a connection (so the
    /// context menu offers `Disconnect`).
    pub(crate) const fn is_active_or_connecting(&self) -> bool {
        matches!(
            self,
            Self::Waking { .. }
                | Self::Connecting { .. }
                | Self::Connected { .. }
                | Self::Reconnecting { .. }
        )
    }

    /// Live sanitized WOL/connect status detail line, if any.
    pub(crate) fn detail(&self) -> Option<&str> {
        match self {
            Self::Waking { detail }
            | Self::Connecting { detail }
            | Self::Reconnecting { detail } => detail.as_deref(),
            Self::Idle | Self::Connected { .. } | Self::Error(_) => None,
        }
    }
}

/// One enabled SSH peer entry shown in the `SSH Peers` sidebar section.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SshPeerEntry {
    /// Stable lowercase config id (`arke-ssh://<id>`).
    pub(crate) id: String,
    /// Friendly display label shown in sidebar, breadcrumbs, tabs, and error pages.
    pub(crate) label: String,
    /// Canonical origin root (`arke-ssh://<id>`).
    pub(crate) root_url: PathBuf,
    /// Initial navigation target (`arke-ssh://<id><start_path>`).
    pub(crate) open_url: PathBuf,
    /// Pre-normalized `arke_core::path::key(&root_url)` for O(1) prefix & label lookups.
    pub(crate) root_key: String,
    /// Launcher endpoint summary shown in hover tooltips.
    pub(crate) endpoint: String,
    /// Current live connection status.
    pub(crate) status: PeerStatus,
    /// Whether "Open in Terminal" is configured for this peer.
    pub(crate) supports_terminal: bool,
    /// Highest lifecycle generation observed (rejects stale out-of-order events).
    attempt_gen: u64,
}

impl SshPeerEntry {
    fn from_info(info: ConfiguredPeerInfo) -> Self {
        Self {
            id: info.id,
            label: info.label,
            root_url: info.root_url,
            open_url: info.open_url,
            root_key: info.root_key,
            endpoint: info.endpoint,
            status: PeerStatus::from_conn_state(info.state),
            supports_terminal: info.supports_terminal,
            attempt_gen: 0,
        }
    }
}

/// Global store of configured SSH peers and their live connection statuses.
pub(crate) struct SshPeersStore {
    enabled: bool,
    source_kind: Option<&'static str>,
    source_path: Option<String>,
    load_error: Option<String>,
    peers: Vec<SshPeerEntry>,
    /// Shared `root_key -> label` map for O(1) breadcrumb/tab/error label lookups.
    labels: Arc<BTreeMap<String, String>>,
    /// Event receiver task (only spawned when `is_active()`).
    _status_task: Option<Task<()>>,
}

struct GlobalSshPeers(Entity<SshPeersStore>);
impl Global for GlobalSshPeers {}

impl SshPeersStore {
    /// Initializes the global store from `remotes`. Spawns zero background tasks when disabled.
    pub(crate) fn init(remotes: &Arc<Remotes>, cx: &mut App) {
        let reg = remotes.ssh_peers_registry();
        let source_kind = reg.source_kind.map(|k| match k {
            arke_remote::peer_config::ConfigSource::Env => "env",
            arke_remote::peer_config::ConfigSource::UserConfig => "user_config",
            arke_remote::peer_config::ConfigSource::ExeDir => "exe_dir",
        });
        let source_path = reg
            .source_path
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned());
        let load_error = reg.load_error.clone();
        let enabled = remotes.has_configured_ssh_peers();
        let peers: Vec<SshPeerEntry> = if enabled {
            remotes
                .configured_ssh_peers()
                .into_iter()
                .map(SshPeerEntry::from_info)
                .collect()
        } else {
            Vec::new()
        };
        let labels = Arc::new(build_label_map(&peers));
        let rx = enabled.then(|| remotes.subscribe_peer_states());

        let entity = cx.new(|cx: &mut gpui::Context<Self>| {
            let status_task = rx.map(|rx| {
                cx.spawn(async move |this, cx| {
                    while let Ok(batch) = rx.recv_async_batch().await {
                        let ok = this
                            .update(cx, |store, cx| {
                                let mut changed = false;
                                for event in batch {
                                    changed |= store.apply_event(event);
                                }
                                if changed {
                                    store.publish_api_snapshot();
                                    cx.notify();
                                }
                            })
                            .is_ok();
                        if !ok {
                            break;
                        }
                    }
                })
            });
            let store = Self {
                enabled,
                source_kind,
                source_path,
                load_error,
                peers,
                labels,
                _status_task: status_task,
            };
            store.publish_api_snapshot();
            store
        });
        cx.set_global(GlobalSshPeers(entity));
    }

    /// Returns the global store entity if initialized (safe in unit tests without `init`).
    pub(crate) fn try_global(cx: &App) -> Option<Entity<Self>> {
        cx.try_global::<GlobalSshPeers>().map(|g| g.0.clone())
    }

    /// Whether SSH peers are intentionally enabled and at least one peer is configured.
    pub(crate) fn is_active(&self) -> bool {
        self.enabled && !self.peers.is_empty()
    }

    /// Enabled peers in deterministic `ssh-peers.json` order.
    pub(crate) fn peers(&self) -> &[SshPeerEntry] {
        &self.peers
    }

    /// Shared `root_key -> friendly label` map for `Explorer`.
    pub(crate) fn labels(&self) -> Arc<BTreeMap<String, String>> {
        Arc::clone(&self.labels)
    }

    /// Snapshot of active WOL/connecting status detail lines (`root_key -> detail`) for `Explorer`.
    pub(crate) fn details(&self) -> Arc<BTreeMap<String, String>> {
        let mut map = BTreeMap::new();
        for peer in &self.peers {
            if let Some(detail) = peer.status.detail() {
                map.insert(peer.root_key.clone(), detail.to_owned());
            }
        }
        Arc::new(map)
    }

    /// Looks up an enabled peer by its config ID.
    pub(crate) fn peer(&self, id: &str) -> Option<&SshPeerEntry> {
        self.peers.iter().find(|p| p.id == id)
    }

    /// Applies one `PeerStateEvent`, ignoring stale generations and returning whether state changed.
    fn apply_event(&mut self, event: PeerStateEvent) -> bool {
        let Some(entry) = self.peers.iter_mut().find(|p| {
            event.peer_id.as_deref().is_some_and(|id| p.id == id)
                || p.root_key == arke_core::path::key(Path::new(&event.origin))
        }) else {
            return false;
        };
        if event.attempt_gen < entry.attempt_gen {
            return false;
        }
        entry.attempt_gen = event.attempt_gen;
        let next = PeerStatus::from_conn_state(event.state);
        if entry.status == next {
            return false;
        }
        entry.status = next;
        true
    }

    /// Publishes the live store snapshot to the integration API (`arke --api '{"v":1,"cmd":"ssh_peers"}'`).
    fn publish_api_snapshot(&self) {
        let peers: Vec<serde_json::Value> = self
            .peers
            .iter()
            .map(|p| {
                let (status, detail, remote_os) = match &p.status {
                    PeerStatus::Idle => ("idle", None, None),
                    PeerStatus::Waking { detail } => ("waking", detail.as_deref(), None),
                    PeerStatus::Connecting { detail } => ("connecting", detail.as_deref(), None),
                    PeerStatus::Connected { remote_os } => {
                        ("connected", None, remote_os.as_deref())
                    }
                    PeerStatus::Reconnecting { detail } => {
                        ("reconnecting", detail.as_deref(), None)
                    }
                    PeerStatus::Error(msg) => ("error", Some(msg.as_str()), None),
                };
                serde_json::json!({
                    "id": p.id,
                    "label": p.label,
                    "root_url": p.root_url.to_string_lossy(),
                    "open_url": p.open_url.to_string_lossy(),
                    "endpoint": p.endpoint,
                    "status": status,
                    "detail": detail,
                    "remote_os": remote_os,
                })
            })
            .collect();
        crate::api::publish_ssh_peers(serde_json::json!({
            "enabled": self.enabled,
            "active": self.is_active(),
            "source_kind": self.source_kind,
            "source_path": self.source_path,
            "load_error": self.load_error,
            "peers": peers,
        }));
    }
}

fn build_label_map(peers: &[SshPeerEntry]) -> BTreeMap<String, String> {
    peers
        .iter()
        .map(|p| (p.root_key.clone(), p.label.clone()))
        .collect()
}

/// Whether SSH peers are enabled and have at least one configured peer (O(1) UI-thread gate).
pub(crate) fn is_enabled(cx: &App) -> bool {
    SshPeersStore::try_global(cx).is_some_and(|s| s.read(cx).is_active())
}

/// Strict ID-bounded origin match: `cur` is either exactly `root_key` or `root_key/...`
/// (prevents `arke-ssh://sp` from matching `arke-ssh://spzeni1`).
pub(crate) fn key_within_origin(cur_key: &str, root_key: &str) -> bool {
    if cur_key == root_key {
        return true;
    }
    cur_key
        .strip_prefix(root_key)
        .is_some_and(|rest| rest.starts_with('/') || rest.starts_with('\\'))
}

/// Whether `path` lies inside the peer rooted at `root_key`.
pub(crate) fn path_in_peer(path: &Path, root_key: &str) -> bool {
    key_within_origin(&arke_core::path::key(path), root_key)
}
