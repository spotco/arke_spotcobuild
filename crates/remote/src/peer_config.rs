// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! Non-git-tracked, disabled-by-default `ssh-peers.json` configuration discovery, schema, and
//! fail-closed validation.
//!
//! Security & zero-footprint invariants:
//! - Out of the box (no `ssh-peers.json`, malformed file, `"enabled": false`, or zero enabled
//!   peers), [`SshPeerRegistry::is_active`] is `false` and Arke spawns zero processes, sends zero
//!   network/WOL traffic, and exposes zero SSH-peer UI.
//! - Automatic discovery inspects **trusted locations only** (never untrusted CWD):
//!   1. `ARKE_SSH_PEERS_CONFIG` environment variable (authoritative & exclusive when set).
//!   2. Arke user roaming config file (`%APPDATA%\Arke\ssh-peers.json`,
//!      `$XDG_CONFIG_HOME/arke/ssh-peers.json`, or `<portable>/data/ssh-peers.json`) injected from
//!      `arke-app` so `arke-remote` keeps a clean dependency graph.
//!   3. `<exe_dir>/ssh-peers.json` beside the `arke` executable.
//! - Relative `command` paths resolve against the trusted config file's parent directory.
//! - `ComSpec` overrides in per-peer `env` are rejected so a config cannot swap the Windows shell.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::Duration;

use arke_core::remote::RemoteUrl;
use arke_peer::client::PeerConnState;
use arke_peer::launch::{PeerLaunchSpec, RemoteShellKind};
use arke_peer::path_map::{ResolvedPath, normalize_url_path, resolve_windows_url};
use arke_peer::proto::PeerOs;
use base64::Engine as _;
use serde::Deserialize;

/// Environment variable pointing to an explicit `ssh-peers.json` (exclusive when set).
pub const ENV_SSH_PEERS_CONFIG: &str = "ARKE_SSH_PEERS_CONFIG";
/// Supported `ssh-peers.json` schema version.
pub const CONFIG_SCHEMA_VERSION: u32 = 1;
/// Hard file size limit for `ssh-peers.json` (1 MiB).
pub const MAX_CONFIG_BYTES: u64 = 1024 * 1024;
/// Default connection/handshake timeout (330s to accommodate 300s WOL readiness on `spzeni1`).
pub const DEFAULT_CONNECT_TIMEOUT_SECS: u64 = 330;
/// Maximum permitted connect timeout (10 minutes).
pub const MAX_CONNECT_TIMEOUT_SECS: u64 = 600;
/// Minimum permitted connect timeout (5 seconds).
pub const MIN_CONNECT_TIMEOUT_SECS: u64 = 5;
/// Default maximum stdout preamble bytes tolerated before `ARKEP001` (64 KiB).
pub const DEFAULT_PREAMBLE_MAX_BYTES: usize = 64 * 1024;
/// Hard upper bound on stdout preamble scanning (256 KiB).
pub const MAX_PREAMBLE_MAX_BYTES: usize = 256 * 1024;
/// Default client keepalive interval (30s; `0` disables).
pub const DEFAULT_KEEPALIVE_INTERVAL_SECS: u64 = 30;
/// Default keepalive reply timeout (15s).
pub const DEFAULT_KEEPALIVE_TIMEOUT_SECS: u64 = 15;

/// Where `ssh-peers.json` was discovered from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfigSource {
    /// Explicit `ARKE_SSH_PEERS_CONFIG` environment variable.
    Env,
    /// Arke roaming user config directory (or portable `data/` directory).
    UserConfig,
    /// Next to the `arke` executable.
    ExeDir,
}

/// How [`crate::Remotes`] should load SSH peer configuration.
#[derive(Clone, Debug, Default)]
pub enum SshPeersConfigSource {
    /// Unconditionally disabled (default for unit tests unless opted in).
    #[default]
    Disabled,
    /// Discover from trusted locations: `ARKE_SSH_PEERS_CONFIG` (exclusive) -> `roaming_file` ->
    /// `<exe_dir>/ssh-peers.json`.
    Discover {
        /// Resolved roaming config path (`arke_platform::paths::ssh_peers_file()`).
        roaming_file: Option<PathBuf>,
        /// Executable directory (`std::env::current_exe().parent()`).
        exe_dir: Option<PathBuf>,
    },
    /// Explicit pre-built registry (hermetic tests & custom embeddings).
    Explicit(SshPeerRegistry),
}

/// Remote shell preference for formatting the remote `arke-peer` command line.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteShellPref {
    /// Automatically choose cross-shell bare or Windows/POSIX quoting based on paths.
    #[default]
    Auto,
    /// Force POSIX single-quote escaping.
    Posix,
    /// Force Windows (`cmd.exe` / PowerShell-safe bare or `-EncodedCommand`).
    WindowsCmd,
    /// Force Windows PowerShell-safe bare or `-EncodedCommand`.
    PowerShell,
}

impl RemoteShellPref {
    /// Formats `launch` according to this shell preference.
    pub fn format_launch(self, launch: &PeerLaunchSpec) -> Result<String, &'static str> {
        match self {
            Self::Auto => launch.default_exec_command(),
            Self::Posix => launch.command_line(RemoteShellKind::Posix),
            Self::WindowsCmd => launch.command_line(RemoteShellKind::WindowsCmd),
            Self::PowerShell => launch.command_line(RemoteShellKind::PowerShell),
        }
    }
}

const fn default_version() -> u32 {
    CONFIG_SCHEMA_VERSION
}

const fn default_true() -> bool {
    true
}

fn default_peer_binary() -> String {
    "arke-peer".to_owned()
}

const fn default_connect_timeout_secs() -> u64 {
    DEFAULT_CONNECT_TIMEOUT_SECS
}

const fn default_keepalive_interval_secs() -> u64 {
    DEFAULT_KEEPALIVE_INTERVAL_SECS
}

const fn default_keepalive_timeout_secs() -> u64 {
    DEFAULT_KEEPALIVE_TIMEOUT_SECS
}

/// On-disk JSON representation of `ssh-peers.json`.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SshPeersFile {
    /// Schema version (must be `1`).
    #[serde(default = "default_version")]
    pub version: u32,
    /// Master opt-in switch (defaults to `false`).
    #[serde(default)]
    pub enabled: bool,
    /// Optional opt-in escape hatch allowing direct `arke-ssh://user@host[:port]` via `russh`.
    #[serde(default)]
    pub allow_direct_russh: bool,
    /// Default remote `arke-peer` binary name or path.
    #[serde(default = "default_peer_binary")]
    pub default_peer_binary: String,
    /// Default handshake/WOL timeout in seconds (330s).
    #[serde(default = "default_connect_timeout_secs")]
    pub default_connect_timeout_secs: u64,
    /// Default keepalive ping interval in seconds (`0` disables).
    #[serde(default = "default_keepalive_interval_secs")]
    pub default_keepalive_interval_secs: u64,
    /// Default keepalive reply timeout in seconds.
    #[serde(default = "default_keepalive_timeout_secs")]
    pub default_keepalive_timeout_secs: u64,
    /// Optional default launcher arguments appended when opening an interactive terminal in a
    /// peer folder (supports `{dir}`, `{dir_b64}`, `{dir_sh}`). Disabled unless configured here
    /// or per-peer.
    #[serde(default)]
    pub default_terminal_args: Option<Vec<String>>,
    /// Explicit configured SSH peers.
    #[serde(default)]
    pub peers: Vec<PeerEntryConfig>,
}

/// Optional per-peer interactive terminal launcher override inside `ssh-peers.json`.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PeerTerminalConfig {
    /// Whether "Open in Terminal" is enabled for this peer (defaults to `true` when present).
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Optional launcher command override (defaults to the peer's `command`).
    #[serde(default)]
    pub command: Option<String>,
    /// Optional base arguments override (defaults to the peer's `args`).
    #[serde(default)]
    pub args: Option<Vec<String>>,
    /// Arguments appended for the target directory, supporting `{dir}`, `{dir_b64}`, `{dir_sh}`.
    /// When omitted, inherits `default_terminal_args` (or empty if none).
    #[serde(default)]
    pub cwd_args: Option<Vec<String>>,
    /// Extra environment variables merged on top of the peer's `env` (`ComSpec` forbidden).
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

/// One peer entry inside `ssh-peers.json`.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PeerEntryConfig {
    /// Unique lowercase URL-safe peer ID (`arke-ssh://<id>/...`).
    pub id: String,
    /// Human-readable display label (defaults to `id`).
    #[serde(default)]
    pub label: Option<String>,
    /// Per-peer toggle (defaults to `true` when listed under an enabled file).
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// SSH launcher command string (e.g. absolute path to `sptmp2_network_computers` script).
    pub command: String,
    /// Optional explicit launcher arguments passed before the remote `arke-peer` command.
    #[serde(default)]
    pub args: Vec<String>,
    /// Optional remote `arke-peer` binary path (overrides `default_peer_binary`).
    #[serde(default)]
    pub peer_binary: Option<String>,
    /// Optional extra fixed arguments passed to `arke-peer`.
    #[serde(default)]
    pub peer_args: Vec<String>,
    /// Optional `--root <dir>` confinement directory passed to `arke-peer`.
    #[serde(default)]
    pub remote_root: Option<String>,
    /// Optional initial remote URL path opened when clicking this peer (defaults to `"/"`).
    #[serde(default)]
    pub start_path: Option<String>,
    /// Optional remote shell preference (`auto` | `posix` | `windows_cmd` | `power_shell`).
    #[serde(default)]
    pub remote_shell: RemoteShellPref,
    /// Optional per-peer handshake/WOL timeout in seconds.
    #[serde(default)]
    pub connect_timeout_secs: Option<u64>,
    /// Optional per-peer stdout preamble limit in bytes (default 64 KiB, max 256 KiB).
    #[serde(default)]
    pub preamble_max_bytes: Option<usize>,
    /// Optional per-peer keepalive interval in seconds (`0` disables).
    #[serde(default)]
    pub keepalive_interval_secs: Option<u64>,
    /// Optional per-peer keepalive timeout in seconds.
    #[serde(default)]
    pub keepalive_timeout_secs: Option<u64>,
    /// Extra environment variables applied to the launcher child process (`ComSpec` forbidden).
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Optional interactive terminal launcher configuration for "Open in Terminal".
    #[serde(default)]
    pub terminal: Option<PeerTerminalConfig>,
}

/// Validated, immutable interactive terminal launcher configuration for one peer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedPeerTerminal {
    /// Launcher command string (relative paths already resolved against config parent dir).
    pub command: String,
    /// Fixed launcher arguments placed before `cwd_args`.
    pub base_args: Vec<String>,
    /// Arguments expanded and appended when a remote directory is targeted.
    pub cwd_args: Vec<String>,
    /// Merged validated environment variables.
    pub env: Vec<(String, String)>,
}

/// Ready-to-spawn interactive terminal invocation resolved for a specific `arke-ssh://` folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeerTerminalCommand {
    /// Friendly window/tab title (e.g. peer label).
    pub title: String,
    /// Local launcher program to run inside the terminal.
    pub program: String,
    /// Expanded argv passed to `program`.
    pub args: Vec<String>,
    /// Environment variables for the launched command.
    pub env: Vec<(String, String)>,
}

/// Validated, immutable runtime configuration for one enabled SSH peer.
#[derive(Clone, Debug)]
pub struct ResolvedPeerConfig {
    /// Lowercase peer ID (`arke-ssh://<id>`).
    pub id: String,
    /// Friendly display label for sidebar, breadcrumbs, tabs, and error pages.
    pub label: String,
    /// Launcher command string (relative paths already resolved against config parent dir if found).
    pub command: String,
    /// Explicit launcher arguments appended before the remote `arke-peer` command.
    pub args: Vec<String>,
    /// Trusted config file directory (used when resolving relative launcher paths).
    pub config_dir: Option<PathBuf>,
    /// Remote `arke-peer` launch spec.
    pub launch: PeerLaunchSpec,
    /// Remote shell quoting preference.
    pub remote_shell: RemoteShellPref,
    /// Normalized initial remote URL path (starts with `/`).
    pub start_path: String,
    /// Handshake/WOL deadline.
    pub connect_timeout: Duration,
    /// Maximum stdout preamble bytes tolerated before `ARKEP001`.
    pub preamble_max_bytes: usize,
    /// Optional keepalive interval.
    pub keepalive_interval: Option<Duration>,
    /// Keepalive response timeout.
    pub keepalive_timeout: Duration,
    /// Validated extra environment variables.
    pub env: Vec<(String, String)>,
    /// Optional validated "Open in Terminal" configuration.
    pub terminal: Option<ResolvedPeerTerminal>,
}

impl ResolvedPeerConfig {
    /// Canonical root URL (`arke-ssh://<id>`).
    #[must_use]
    pub fn root_url(&self) -> RemoteUrl {
        RemoteUrl::from_path(Path::new(&format!("arke-ssh://{}", self.id)))
            .unwrap_or_else(|| unreachable!("validated peer id always forms valid RemoteUrl"))
    }

    /// Initial open URL (`arke-ssh://<id>` or `arke-ssh://<id><start_path>`).
    #[must_use]
    pub fn open_url(&self) -> RemoteUrl {
        self.root_url().with_path(&self.start_path)
    }
}

/// UI-safe snapshot of one enabled configured peer and its current live connection state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfiguredPeerInfo {
    /// Lowercase peer ID (`arke-ssh://<id>`).
    pub id: String,
    /// Friendly display label.
    pub label: String,
    /// Canonical origin root (`arke-ssh://<id>`).
    pub root_url: PathBuf,
    /// Initial navigation target (`arke-ssh://<id><start_path>`).
    pub open_url: PathBuf,
    /// Pre-normalized `arke_core::path::key(&root_url)` for O(1) prefix & label lookups.
    pub root_key: String,
    /// Concise endpoint/launcher summary for tooltips.
    pub endpoint: String,
    /// Current live connection state (O(1) snapshot).
    pub state: PeerConnState,
    /// Whether "Open in Terminal" is configured for this peer.
    pub supports_terminal: bool,
}

/// Validated in-memory registry of configured SSH peers.
#[derive(Clone, Debug, Default)]
pub struct SshPeerRegistry {
    /// Whether SSH peers are intentionally enabled.
    pub enabled: bool,
    /// Whether ad-hoc `arke-ssh://user@host[:port]` direct `russh` connections are allowed.
    pub allow_direct_russh: bool,
    /// Discovered config file path, if any.
    pub source_path: Option<PathBuf>,
    /// Where the config file came from, if any.
    pub source_kind: Option<ConfigSource>,
    /// Insertion-ordered enabled peer IDs (deterministic sidebar order).
    pub ordered_ids: Vec<String>,
    /// `id -> ResolvedPeerConfig` for enabled peers only.
    pub peers: HashMap<String, ResolvedPeerConfig>,
    /// Non-fatal load/validation diagnostic when a config file failed fail-closed validation.
    pub load_error: Option<String>,
}

impl SshPeerRegistry {
    /// Whether at least one enabled peer is configured (or direct `russh` is explicitly enabled).
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.enabled && (!self.ordered_ids.is_empty() || self.allow_direct_russh)
    }

    /// Whether the sidebar should show the `SSH Peers` section (requires >= 1 enabled peer).
    #[must_use]
    pub fn has_configured_peers(&self) -> bool {
        self.enabled && !self.ordered_ids.is_empty()
    }

    /// Helper for unit/integration tests that exercise direct in-process `russh` SSH peers.
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn direct_russh_for_tests() -> Self {
        Self {
            enabled: true,
            allow_direct_russh: true,
            ..Self::default()
        }
    }

    /// Builds an in-memory registry from parsed [`SshPeersFile`] JSON bytes (useful for tests).
    pub fn from_json_bytes(
        bytes: &[u8],
        source_path: Option<PathBuf>,
        source_kind: Option<ConfigSource>,
    ) -> Self {
        let config_dir = source_path
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_path_buf);
        match parse_and_validate(bytes, config_dir.as_deref()) {
            Ok(mut reg) => {
                reg.source_path = source_path;
                reg.source_kind = source_kind;
                reg
            }
            Err(err) => {
                log::error!("ssh-peers.json rejected (failing closed): {err}");
                Self {
                    enabled: false,
                    source_path,
                    source_kind,
                    load_error: Some(err),
                    ..Self::default()
                }
            }
        }
    }
}

/// Loads [`SshPeerRegistry`] according to `source`. Never spawns processes or touches the network.
#[must_use]
pub fn load_registry(source: &SshPeersConfigSource) -> SshPeerRegistry {
    match source {
        SshPeersConfigSource::Disabled => SshPeerRegistry::default(),
        SshPeersConfigSource::Explicit(reg) => reg.clone(),
        SshPeersConfigSource::Discover {
            roaming_file,
            exe_dir,
        } => {
            let env_val = std::env::var_os(ENV_SSH_PEERS_CONFIG);
            load_from_trusted_locations(
                env_val.as_deref(),
                roaming_file.as_deref(),
                exe_dir.as_deref(),
            )
        }
    }
}

/// Pure, testable discovery across trusted locations ONLY (never CWD):
/// 1. `env_override` (`ARKE_SSH_PEERS_CONFIG`): authoritative & exclusive when set & non-empty.
/// 2. `roaming_file` (`%APPDATA%\Arke\ssh-peers.json` / `$XDG_CONFIG_HOME/arke/ssh-peers.json`).
/// 3. `<exe_dir>/ssh-peers.json`.
#[must_use]
pub fn load_from_trusted_locations(
    env_override: Option<&std::ffi::OsStr>,
    roaming_file: Option<&Path>,
    exe_dir: Option<&Path>,
) -> SshPeerRegistry {
    let candidate = if let Some(raw) = env_override.filter(|v| !v.is_empty()) {
        // Exclusive: when ARKE_SSH_PEERS_CONFIG is set, never fall through to roaming or exe_dir.
        Some((PathBuf::from(raw), ConfigSource::Env))
    } else if let Some(path) = roaming_file.filter(|p| p.is_file()) {
        Some((path.to_path_buf(), ConfigSource::UserConfig))
    } else {
        exe_dir
            .map(|d| d.join("ssh-peers.json"))
            .filter(|p| p.is_file())
            .map(|path| (path, ConfigSource::ExeDir))
    };

    let Some((path, kind)) = candidate else {
        return SshPeerRegistry::default();
    };

    let meta = match std::fs::metadata(&path) {
        Ok(m) => m,
        Err(err) => {
            let msg = format!("cannot stat {}: {err}", path.display());
            if kind == ConfigSource::Env {
                log::warn!("ssh-peers config unavailable: {msg}");
            }
            return SshPeerRegistry {
                enabled: false,
                source_path: Some(path),
                source_kind: Some(kind),
                load_error: Some(msg),
                ..SshPeerRegistry::default()
            };
        }
    };
    if !meta.is_file() {
        return SshPeerRegistry {
            enabled: false,
            source_path: Some(path),
            source_kind: Some(kind),
            load_error: Some("ssh-peers.json must be a regular file".to_owned()),
            ..SshPeerRegistry::default()
        };
    }
    if meta.len() > MAX_CONFIG_BYTES {
        return SshPeerRegistry {
            enabled: false,
            source_path: Some(path),
            source_kind: Some(kind),
            load_error: Some(format!(
                "ssh-peers.json exceeds {MAX_CONFIG_BYTES} byte limit"
            )),
            ..SshPeerRegistry::default()
        };
    }
    match std::fs::read(&path) {
        Ok(bytes) => SshPeerRegistry::from_json_bytes(&bytes, Some(path), Some(kind)),
        Err(err) => SshPeerRegistry {
            enabled: false,
            source_path: Some(path),
            source_kind: Some(kind),
            load_error: Some(format!("cannot read ssh-peers.json: {err}")),
            ..SshPeerRegistry::default()
        },
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "single-pass fail-closed schema validation for ssh-peers.json"
)]
fn parse_and_validate(bytes: &[u8], config_dir: Option<&Path>) -> Result<SshPeerRegistry, String> {
    if bytes.len() as u64 > MAX_CONFIG_BYTES {
        return Err(format!(
            "ssh-peers.json exceeds {MAX_CONFIG_BYTES} byte limit"
        ));
    }
    let parsed: SshPeersFile =
        serde_json::from_slice(bytes).map_err(|err| format!("invalid JSON: {err}"))?;
    if parsed.version != CONFIG_SCHEMA_VERSION {
        return Err(format!(
            "unsupported ssh-peers.json version {} (expected {CONFIG_SCHEMA_VERSION})",
            parsed.version
        ));
    }
    if !parsed.enabled {
        return Ok(SshPeerRegistry::default());
    }

    validate_no_ctrl("default_peer_binary", &parsed.default_peer_binary)?;
    if parsed.default_peer_binary.trim().is_empty() {
        return Err("default_peer_binary cannot be empty".to_owned());
    }
    if parsed.default_connect_timeout_secs == 0 {
        return Err("default_connect_timeout_secs must be >= 1".to_owned());
    }
    if let Some(ref default_term_args) = parsed.default_terminal_args {
        for arg in default_term_args {
            validate_no_ctrl_strict("default_terminal_args", arg)?;
        }
    }

    let mut ordered_ids = Vec::new();
    let mut peers = HashMap::new();
    let mut seen_ids = std::collections::HashSet::new();

    for entry in parsed.peers {
        let id = entry.id.trim().to_ascii_lowercase();
        if !is_valid_peer_id(&id) {
            return Err(format!(
                "invalid peer id {:?}: must match ^[a-z0-9][a-z0-9._-]{{0,63}}$",
                entry.id
            ));
        }
        if !seen_ids.insert(id.clone()) {
            return Err(format!("duplicate peer id {id:?}"));
        }
        if !entry.enabled {
            continue;
        }

        validate_no_ctrl("command", &entry.command)?;
        let raw_cmd = entry.command.trim();
        if raw_cmd.is_empty() {
            return Err(format!("peer {id:?}: command cannot be empty"));
        }
        let command = resolve_relative_command(raw_cmd, config_dir);

        for arg in &entry.args {
            validate_no_ctrl("args", arg)?;
        }

        let peer_binary = entry
            .peer_binary
            .as_deref()
            .unwrap_or(&parsed.default_peer_binary)
            .trim()
            .to_owned();
        validate_no_ctrl("peer_binary", &peer_binary)?;
        if peer_binary.is_empty() {
            return Err(format!("peer {id:?}: peer_binary cannot be empty"));
        }

        for arg in &entry.peer_args {
            validate_no_ctrl("peer_args", arg)?;
        }

        let remote_root = match entry.remote_root {
            Some(r) => {
                validate_no_ctrl("remote_root", &r)?;
                let trimmed = r.trim().to_owned();
                if trimmed.is_empty() {
                    None
                } else {
                    Some(trimmed)
                }
            }
            None => None,
        };

        let start_path = normalize_start_path(entry.start_path.as_deref(), remote_root.is_some())
            .map_err(|msg| format!("peer {id:?}: {msg}"))?;

        let timeout_secs = entry
            .connect_timeout_secs
            .unwrap_or(parsed.default_connect_timeout_secs);
        if timeout_secs == 0 {
            return Err(format!("peer {id:?}: connect_timeout_secs must be >= 1"));
        }
        let connect_timeout = Duration::from_secs(
            timeout_secs.clamp(MIN_CONNECT_TIMEOUT_SECS, MAX_CONNECT_TIMEOUT_SECS),
        );

        let preamble_max_bytes = entry
            .preamble_max_bytes
            .unwrap_or(DEFAULT_PREAMBLE_MAX_BYTES)
            .min(MAX_PREAMBLE_MAX_BYTES);

        let ka_secs = entry
            .keepalive_interval_secs
            .unwrap_or(parsed.default_keepalive_interval_secs);
        let keepalive_interval = if ka_secs == 0 {
            None
        } else {
            Some(Duration::from_secs(ka_secs.clamp(5, 300)))
        };
        let keepalive_timeout = Duration::from_secs(
            entry
                .keepalive_timeout_secs
                .unwrap_or(parsed.default_keepalive_timeout_secs)
                .clamp(5, 120),
        );

        let mut env = Vec::with_capacity(entry.env.len());
        for (k, v) in entry.env {
            validate_no_ctrl("env key", &k)?;
            validate_no_ctrl("env value", &v)?;
            if k.is_empty() || k.contains('=') || k.starts_with('-') {
                return Err(format!("peer {id:?}: invalid env key {k:?}"));
            }
            if k.eq_ignore_ascii_case("COMSPEC") {
                return Err(format!(
                    "peer {id:?}: overriding ComSpec in peer env is forbidden"
                ));
            }
            env.push((k, v));
        }

        let label = entry
            .label
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map_or_else(|| id.clone(), str::to_owned);
        validate_no_ctrl("label", &label)?;

        let mut launch = PeerLaunchSpec::with_binary(peer_binary);
        if let Some(root) = remote_root {
            launch = launch.with_root(root);
        }
        launch.extra_args = entry.peer_args;
        // Validate that the launch command formats cleanly up front.
        entry
            .remote_shell
            .format_launch(&launch)
            .map_err(|msg| format!("peer {id:?}: invalid peer launch config: {msg}"))?;

        let terminal = resolve_terminal_config(
            &id,
            &command,
            &entry.args,
            &env,
            parsed.default_terminal_args.as_deref(),
            entry.terminal,
            config_dir,
        )?;

        ordered_ids.push(id.clone());
        peers.insert(
            id.clone(),
            ResolvedPeerConfig {
                id,
                label,
                command,
                args: entry.args,
                config_dir: config_dir.map(Path::to_path_buf),
                launch,
                remote_shell: entry.remote_shell,
                start_path,
                connect_timeout,
                preamble_max_bytes,
                keepalive_interval,
                keepalive_timeout,
                env,
                terminal,
            },
        );
    }

    Ok(SshPeerRegistry {
        enabled: true,
        allow_direct_russh: parsed.allow_direct_russh,
        source_path: None,
        source_kind: None,
        ordered_ids,
        peers,
        load_error: None,
    })
}

fn validate_no_ctrl_strict(field: &str, value: &str) -> Result<(), String> {
    if value.chars().any(char::is_control) {
        return Err(format!("{field} cannot contain control characters"));
    }
    Ok(())
}

/// Validates and resolves optional per-peer or file-default terminal configuration.
fn resolve_terminal_config(
    id: &str,
    peer_command: &str,
    peer_args: &[String],
    peer_env: &[(String, String)],
    default_terminal_args: Option<&[String]>,
    override_cfg: Option<PeerTerminalConfig>,
    config_dir: Option<&Path>,
) -> Result<Option<ResolvedPeerTerminal>, String> {
    match override_cfg {
        None => {
            let Some(cwd_args) = default_terminal_args else {
                return Ok(None);
            };
            validate_no_ctrl_strict("terminal.command", peer_command)?;
            for arg in peer_args {
                validate_no_ctrl_strict("terminal.args", arg)?;
            }
            for (k, v) in peer_env {
                validate_no_ctrl_strict("terminal.env key", k)?;
                validate_no_ctrl_strict("terminal.env value", v)?;
            }
            Ok(Some(ResolvedPeerTerminal {
                command: peer_command.to_owned(),
                base_args: peer_args.to_vec(),
                cwd_args: cwd_args.to_vec(),
                env: peer_env.to_vec(),
            }))
        }
        Some(term) => {
            if !term.enabled {
                return Ok(None);
            }
            let command = match term.command {
                Some(raw) => {
                    validate_no_ctrl_strict("terminal.command", &raw)?;
                    let trimmed = raw.trim();
                    if trimmed.is_empty() {
                        return Err(format!("peer {id:?}: terminal.command cannot be empty"));
                    }
                    resolve_relative_command(trimmed, config_dir)
                }
                None => {
                    validate_no_ctrl_strict("terminal.command", peer_command)?;
                    peer_command.to_owned()
                }
            };
            let base_args = match term.args {
                Some(args) => {
                    for arg in &args {
                        validate_no_ctrl_strict("terminal.args", arg)?;
                    }
                    args
                }
                None => {
                    for arg in peer_args {
                        validate_no_ctrl_strict("terminal.args", arg)?;
                    }
                    peer_args.to_vec()
                }
            };
            let cwd_args = match term.cwd_args {
                Some(args) => {
                    for arg in &args {
                        validate_no_ctrl_strict("terminal.cwd_args", arg)?;
                    }
                    args
                }
                None => default_terminal_args.map_or_else(Vec::new, ToOwned::to_owned),
            };
            let mut merged_env: BTreeMap<String, String> = peer_env.iter().cloned().collect();
            for (k, v) in term.env {
                validate_no_ctrl_strict("terminal.env key", &k)?;
                validate_no_ctrl_strict("terminal.env value", &v)?;
                if k.is_empty() || k.contains('=') || k.starts_with('-') {
                    return Err(format!("peer {id:?}: invalid terminal.env key {k:?}"));
                }
                if k.eq_ignore_ascii_case("COMSPEC") {
                    return Err(format!(
                        "peer {id:?}: overriding ComSpec in terminal.env is forbidden"
                    ));
                }
                merged_env.insert(k, v);
            }
            for (k, v) in &merged_env {
                validate_no_ctrl_strict("terminal.env key", k)?;
                validate_no_ctrl_strict("terminal.env value", v)?;
            }
            Ok(Some(ResolvedPeerTerminal {
                command,
                base_args,
                cwd_args,
                env: merged_env.into_iter().collect(),
            }))
        }
    }
}

/// Whether `cfg` targets a Windows peer (from live `PeerOs`, explicit shell pref, or `.exe` binary).
fn is_windows_peer(cfg: &ResolvedPeerConfig, live_os: Option<PeerOs>) -> bool {
    if let Some(os) = live_os {
        return os == PeerOs::Windows;
    }
    if matches!(
        cfg.remote_shell,
        RemoteShellPref::WindowsCmd | RemoteShellPref::PowerShell
    ) {
        return true;
    }
    cfg.launch.binary.to_ascii_lowercase().ends_with(".exe")
}

/// Translates an `arke-ssh://` URL path into the remote native directory path, or `None` when
/// targeting a synthetic Windows drives root (`arke-ssh://<win-peer>/`) so the terminal opens
/// in the remote user's default home directory.
pub fn resolve_peer_terminal_dir(
    url_path: &str,
    cfg: &ResolvedPeerConfig,
    live_os: Option<PeerOs>,
) -> Result<Option<String>, String> {
    validate_no_ctrl_strict("remote path", url_path)?;

    if let Some(ref root) = cfg.launch.root {
        // Check raw segments across both `/` and `\` before normalization so backslash traversal
        // or drive/ADS colon segments cannot bypass confinement.
        for seg in url_path.split(['/', '\\']) {
            if seg == ".." {
                return Err("remote path escapes configured remote_root".to_owned());
            }
            if seg.contains(':') {
                return Err("remote path segment under remote_root cannot contain ':'".to_owned());
            }
        }
        let norm = normalize_url_path(url_path).map_err(|e| e.to_string())?;
        let rel = norm.trim_start_matches('/');
        if rel.is_empty() {
            return Ok(Some(root.clone()));
        }
        let sep = if root.contains('\\') || is_windows_peer(cfg, live_os) {
            '\\'
        } else {
            '/'
        };
        let mut out = root.trim_end_matches(['/', '\\']).to_owned();
        if out.len() == 2 && out.as_bytes()[0].is_ascii_alphabetic() && out.as_bytes()[1] == b':' {
            out.push('\\');
        } else if !out.ends_with(sep) {
            out.push(sep);
        }
        if sep == '\\' {
            out.push_str(&rel.replace('/', "\\"));
        } else {
            out.push_str(rel);
        }
        return Ok(Some(out));
    }

    let norm = normalize_url_path(url_path).map_err(|e| e.to_string())?;

    if is_windows_peer(cfg, live_os) {
        return match resolve_windows_url(&norm).map_err(|e| e.to_string())? {
            ResolvedPath::WindowsDriveRoot => Ok(None),
            ResolvedPath::Fs(path) => Ok(Some(path.to_string_lossy().into_owned())),
        };
    }

    // Explicit `/C:` / `/C:/...` drive syntax only when OS is not yet confirmed as non-Windows.
    if live_os.is_none() {
        let bytes = norm.as_bytes();
        if bytes.len() >= 3
            && bytes[0] == b'/'
            && bytes[1].is_ascii_alphabetic()
            && bytes[2] == b':'
            && (bytes.len() == 3 || bytes[3] == b'/')
        {
            return match resolve_windows_url(&norm).map_err(|e| e.to_string())? {
                ResolvedPath::WindowsDriveRoot => Ok(None),
                ResolvedPath::Fs(path) => Ok(Some(path.to_string_lossy().into_owned())),
            };
        }
    }

    Ok(Some(norm))
}

fn posix_single_quote(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('\'');
    for ch in value.chars() {
        if ch == '\'' {
            out.push_str("'\"'\"'");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

/// Single-pass placeholder substitution so substituted directory text (e.g. a folder literally
/// named `{dir}`) is never re-scanned or substituted again.
fn expand_terminal_template(template: &str, dir: &str, dir_b64: &str, dir_sh: &str) -> String {
    let mut out = String::with_capacity(template.len() + dir.len());
    let mut rest = template;
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix("{dir_b64}") {
            out.push_str(dir_b64);
            rest = after;
        } else if let Some(after) = rest.strip_prefix("{dir_sh}") {
            out.push_str(dir_sh);
            rest = after;
        } else if let Some(after) = rest.strip_prefix("{dir}") {
            out.push_str(dir);
            rest = after;
        } else {
            let mut chars = rest.chars();
            if let Some(ch) = chars.next() {
                out.push(ch);
                rest = chars.as_str();
            }
        }
    }
    out
}

/// Builds the ready-to-spawn [`PeerTerminalCommand`] for `cfg` at `url_path`.
pub fn build_peer_terminal_command(
    cfg: &ResolvedPeerConfig,
    url_path: &str,
    live_os: Option<PeerOs>,
) -> Result<PeerTerminalCommand, String> {
    let term = cfg
        .terminal
        .as_ref()
        .ok_or_else(|| format!("peer {:?} has no terminal configuration", cfg.id))?;
    let (program, mut args) = crate::ssh_peer::resolve_launcher_argv(
        &term.command,
        &term.base_args,
        cfg.config_dir.as_deref(),
    )
    .map_err(|err| format!("peer {:?}: {err}", cfg.id))?;
    let remote_dir = resolve_peer_terminal_dir(url_path, cfg, live_os)?;
    if let Some(dir) = remote_dir {
        let dir_b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(dir.as_bytes());
        let dir_sh = posix_single_quote(&dir);
        for template in &term.cwd_args {
            args.push(expand_terminal_template(template, &dir, &dir_b64, &dir_sh));
        }
    }
    Ok(PeerTerminalCommand {
        title: cfg.label.clone(),
        program,
        args,
        env: term.env.clone(),
    })
}

/// Validates peer IDs (`^[a-z0-9][a-z0-9._-]{0,63}$`).
#[must_use]
pub fn is_valid_peer_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 {
        return false;
    }
    if !bytes[0].is_ascii_lowercase() && !bytes[0].is_ascii_digit() {
        return false;
    }
    bytes
        .iter()
        .all(|&b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-'))
}

fn validate_no_ctrl(field: &str, value: &str) -> Result<(), String> {
    if value.contains(['\0', '\r', '\n']) {
        return Err(format!("{field} contains forbidden control characters"));
    }
    Ok(())
}

/// Resolves a relative launcher path against `config_dir` when it directly points to a file there.
/// Relative path commands (containing `/` or `\` or starting with `.`) are also anchored at
/// spawn time in `ssh_peer::resolve_command_argv` so untrusted process CWD is never consulted.
fn resolve_relative_command(raw_cmd: &str, config_dir: Option<&Path>) -> String {
    let p = Path::new(raw_cmd);
    if !p.is_absolute()
        && let Some(dir) = config_dir
    {
        let joined = dir.join(p);
        if joined.is_file() {
            return joined.to_string_lossy().into_owned();
        }
    }
    raw_cmd.to_owned()
}

/// Normalizes `start_path` (supporting Windows `C:\foo` -> `/C:/foo` when not jailed under
/// `--root`, and rejecting `:` segments when `has_remote_root` is true).
fn normalize_start_path(raw: Option<&str>, has_remote_root: bool) -> Result<String, String> {
    let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok("/".to_owned());
    };
    validate_no_ctrl("start_path", raw)?;
    // Support Windows drive syntax like `C:\Users\spotco` when `remote_root` is not set.
    let converted = if !has_remote_root
        && raw.len() >= 2
        && raw.as_bytes()[0].is_ascii_alphabetic()
        && raw.as_bytes()[1] == b':'
    {
        format!("/{}", raw.replace('\\', "/"))
    } else {
        raw.to_owned()
    };
    let norm =
        normalize_url_path(&converted).map_err(|err| format!("invalid start_path: {err}"))?;
    if has_remote_root
        && norm
            .split('/')
            .filter(|s| !s.is_empty())
            .any(|seg| seg.contains(':'))
    {
        return Err("start_path cannot contain ':' segments when remote_root is set".to_owned());
    }
    Ok(norm)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_by_default_when_missing_or_false() {
        let reg = load_from_trusted_locations(None, None, None);
        assert!(!reg.is_active());
        assert!(!reg.has_configured_peers());

        let reg = SshPeerRegistry::from_json_bytes(
            br#"{"version":1,"enabled":false,"peers":[{"id":"spzeni1","command":"/bin/true"}]}"#,
            None,
            None,
        );
        assert!(!reg.is_active());
        assert!(reg.peers.is_empty());
    }

    #[test]
    fn env_override_is_exclusive_and_cwd_is_never_discovered() {
        let tmp = tempfile::tempdir().unwrap();
        let roaming = tmp.path().join("roaming.json");
        std::fs::write(
            &roaming,
            br#"{"version":1,"enabled":true,"peers":[{"id":"spzeni1","command":"/bin/true"}]}"#,
        )
        .unwrap();

        // When ARKE_SSH_PEERS_CONFIG points to a missing file, it must NOT fall through to roaming!
        let missing = tmp.path().join("missing.json");
        let reg = load_from_trusted_locations(Some(missing.as_os_str()), Some(&roaming), None);
        assert!(!reg.is_active());
        assert!(reg.load_error.is_some());

        // When env is unset, roaming file loads cleanly.
        let reg = load_from_trusted_locations(None, Some(&roaming), None);
        assert!(reg.is_active());
        assert_eq!(reg.ordered_ids, vec!["spzeni1"]);
        assert_eq!(reg.source_kind, Some(ConfigSource::UserConfig));
    }

    #[test]
    fn rejects_invalid_ids_duplicate_ids_comspec_override_and_bad_start_path() {
        // Invalid ID
        let bad_id = SshPeerRegistry::from_json_bytes(
            br#"{"version":1,"enabled":true,"peers":[{"id":"bad/id","command":"/bin/true"}]}"#,
            None,
            None,
        );
        assert!(!bad_id.is_active());
        assert!(bad_id.load_error.is_some());

        // Duplicate ID
        let dup = SshPeerRegistry::from_json_bytes(
            br#"{"version":1,"enabled":true,"peers":[
                {"id":"spzeni1","command":"/bin/true"},
                {"id":"SPZENI1","command":"/bin/true"}
            ]}"#,
            None,
            None,
        );
        assert!(!dup.is_active());

        // ComSpec env override forbidden
        let comspec = SshPeerRegistry::from_json_bytes(
            br#"{"version":1,"enabled":true,"peers":[
                {"id":"win","command":"C:\\spzeni.bat","env":{"ComSpec":"C:\\evil.exe"}}
            ]}"#,
            None,
            None,
        );
        assert!(!comspec.is_active());

        // start_path with ':' rejected when remote_root is set
        let bad_start = SshPeerRegistry::from_json_bytes(
            br#"{"version":1,"enabled":true,"peers":[
                {"id":"win","command":"/bin/true","remote_root":"/tmp/jail","start_path":"/C:/Users"}
            ]}"#,
            None,
            None,
        );
        assert!(!bad_start.is_active());

        // Windows start_path converts cleanly when remote_root is None
        let ok_win = SshPeerRegistry::from_json_bytes(
            br#"{"version":1,"enabled":true,"peers":[
                {"id":"asus2025","label":"ASUS 2025","command":"F:\\dev\\spzeni.bat","start_path":"C:\\Users\\spotco"}
            ]}"#,
            None,
            None,
        );
        assert!(ok_win.is_active());
        let p = ok_win.peers.get("asus2025").unwrap();
        assert_eq!(p.start_path, "/C:/Users/spotco");
        assert_eq!(p.connect_timeout, Duration::from_secs(330));
        assert_eq!(
            p.open_url().to_string(),
            "arke-ssh://asus2025/C:/Users/spotco"
        );
        assert!(p.terminal.is_none());
    }

    #[test]
    fn terminal_config_inherits_defaults_expands_placeholders_and_handles_windows_roots() {
        let bash_cmd = if cfg!(windows) {
            r"C:\\Tools\\bash.exe"
        } else {
            "/bin/bash"
        };
        let win_cmd = if cfg!(windows) {
            r"E:\\dev\\sptmp2_network_computers\\ssh\\win\\asus2025.bat"
        } else {
            "/home/spotco/dev/sptmp2_network_computers/ssh/unix/asus2025.sh"
        };
        let true_cmd = if cfg!(windows) {
            r"C:\\Tools\\true.exe"
        } else {
            "/bin/true"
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
                        "command": "{bash_cmd}",
                        "args": ["/home/spotco/dev/sptmp2_network_computers/ssh/unix/macbook2016.sh"],
                        "peer_binary": "/home/spotco/.local/bin/arke-peer",
                        "start_path": "/home/spotco",
                        "env": {{ "PYTHONDONTWRITEBYTECODE": "1" }}
                    }},
                    {{
                        "id": "asus2025",
                        "label": "asus2025 (Windows)",
                        "command": "{win_cmd}",
                        "peer_binary": "C:/Users/mooto/.local/bin/arke-peer.exe",
                        "start_path": "/"
                    }},
                    {{
                        "id": "no-term",
                        "command": "{true_cmd}",
                        "terminal": {{ "enabled": false }}
                    }}
                ]
            }}"#
        );
        let reg = SshPeerRegistry::from_json_bytes(json.as_bytes(), None, None);
        assert!(reg.is_active(), "{:?}", reg.load_error);

        // Linux peer expands POSIX dir to URL-safe base64.
        let mb = reg.peers.get("macbook2016").unwrap();
        let cmd =
            build_peer_terminal_command(mb, "/home/spotco/my dir", Some(PeerOs::Linux)).unwrap();
        assert_eq!(cmd.title, "macbook2016 (Linux)");
        let expected_bash = if cfg!(windows) {
            r"C:\Tools\bash.exe"
        } else {
            "/bin/bash"
        };
        assert_eq!(cmd.program, expected_bash);
        let expected_b64 =
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b"/home/spotco/my dir");
        assert_eq!(
            cmd.args,
            vec![
                "/home/spotco/dev/sptmp2_network_computers/ssh/unix/macbook2016.sh",
                "--interactive-cwd-b64",
                &expected_b64,
            ]
        );
        assert_eq!(
            cmd.env,
            vec![("PYTHONDONTWRITEBYTECODE".to_owned(), "1".to_owned())]
        );

        // Windows peer converts both `/E/dev/sub` (colon-free peer format) and `/E:/dev/sub`,
        // plus `/C` -> `C:\`.
        let win = reg.peers.get("asus2025").unwrap();
        let cmd_colon_free = build_peer_terminal_command(win, "/E/dev/sub", None).unwrap();
        let expected_win = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(br"E:\dev\sub");
        assert_eq!(
            cmd_colon_free.args,
            vec!["--interactive-cwd-b64", expected_win.as_str()]
        );

        let cmd_sub = build_peer_terminal_command(win, "/E:/dev/sub", None).unwrap();
        assert_eq!(
            cmd_sub.args,
            vec!["--interactive-cwd-b64", expected_win.as_str()]
        );

        let cmd_drive = build_peer_terminal_command(win, "/C", None).unwrap();
        let expected_drive = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(br"C:\");
        assert_eq!(
            cmd_drive.args,
            vec!["--interactive-cwd-b64", expected_drive.as_str()]
        );

        // Linux peer keeps `/C` as a normal POSIX directory `/C` (not a Windows drive).
        let cmd_linux_c = build_peer_terminal_command(mb, "/C", Some(PeerOs::Linux)).unwrap();
        let expected_linux_c = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b"/C");
        assert_eq!(
            cmd_linux_c.args.last().map(String::as_str),
            Some(expected_linux_c.as_str())
        );

        // Synthetic Windows drives root `/` omits cwd_args so terminal lands in remote home.
        let cmd_root = build_peer_terminal_command(win, "/", None).unwrap();
        assert!(cmd_root.args.is_empty());

        // Opt-out peer has no terminal.
        let no_term = reg.peers.get("no-term").unwrap();
        assert!(no_term.terminal.is_none());
        assert!(build_peer_terminal_command(no_term, "/", None).is_err());

        // Confirmed Linux peer keeps literal `/C:` as POSIX path (does not rewrite to `C:\`).
        let cmd_linux_colon = build_peer_terminal_command(mb, "/C:", Some(PeerOs::Linux)).unwrap();
        let expected_linux_colon = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b"/C:");
        assert_eq!(
            cmd_linux_colon.args.last().map(String::as_str),
            Some(expected_linux_colon.as_str())
        );

        // Single-pass template expansion prevents `{dir_sh}` -> `{dir}` re-substitution injection.
        let sh_reg = SshPeerRegistry::from_json_bytes(
            br#"{
                "version": 1,
                "enabled": true,
                "peers": [{
                    "id": "rawssh",
                    "command": "ssh",
                    "terminal": {
                        "args": ["-tt", "u@h"],
                        "cwd_args": ["cd -- {dir_sh} && exec $SHELL -l"]
                    }
                }]
            }"#,
            None,
            None,
        );
        let rawssh = sh_reg.peers.get("rawssh").unwrap();
        let injected =
            build_peer_terminal_command(rawssh, "/tmp/{dir}';id;'", Some(PeerOs::Linux)).unwrap();
        assert_eq!(
            injected.args.last().map(String::as_str),
            Some("cd -- '/tmp/{dir}'\"'\"';id;'\"'\"'' && exec $SHELL -l")
        );

        // `remote_root` rejects backslash traversal and colon segments; control chars & leading `-` env keys rejected.
        let jailed_json = format!(
            r#"{{
                "version": 1,
                "enabled": true,
                "default_terminal_args": ["--interactive-cwd", "{{dir}}"],
                "peers": [{{
                    "id": "jailed",
                    "command": "{true_cmd}",
                    "remote_root": "/srv/jail"
                }}]
            }}"#
        );
        let jailed_reg = SshPeerRegistry::from_json_bytes(jailed_json.as_bytes(), None, None);
        let jailed = jailed_reg.peers.get("jailed").unwrap();
        assert!(
            build_peer_terminal_command(jailed, r"/foo\..\..\etc", Some(PeerOs::Linux)).is_err()
        );
        assert!(build_peer_terminal_command(jailed, "/C:evil", Some(PeerOs::Linux)).is_err());
        assert!(build_peer_terminal_command(jailed, "/ok\x1bdir", Some(PeerOs::Linux)).is_err());

        // Relative launcher paths without config_dir fail closed (never resolve against CWD).
        let rel_reg = SshPeerRegistry::from_json_bytes(
            br#"{
                "version": 1,
                "enabled": true,
                "default_terminal_args": ["--interactive-cwd-b64", "{dir_b64}"],
                "peers": [{
                    "id": "rel",
                    "command": "./relative-launcher.sh"
                }]
            }"#,
            None,
            None,
        );
        let rel = rel_reg.peers.get("rel").unwrap();
        assert!(build_peer_terminal_command(rel, "/", Some(PeerOs::Linux)).is_err());

        // Leading `-` env keys are rejected so `/usr/bin/env` cannot interpret them as flags.
        let bad_env = SshPeerRegistry::from_json_bytes(
            br#"{
                "version": 1,
                "enabled": true,
                "peers": [{
                    "id": "badenv",
                    "command": "/bin/true",
                    "env": { "-u": "PATH" }
                }]
            }"#,
            None,
            None,
        );
        assert!(!bad_env.is_active());
    }
}
