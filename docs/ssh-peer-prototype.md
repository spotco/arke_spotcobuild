# SSH-Only Arke Peers (`ssh-peer`) — Architecture, Prototype Proofs & Roadmap

**Branch:** `ssh-peer` (forked from `origin/master` @ `ac1a2d7c8f8d33ffe5c544fd06b24b167f7ab23c`)  
**Handoff:** [SpotcoAgentComms#390](https://github.com/spotco/SpotcoAgentComms/issues/390)  
**Status:** Prototype (not merged to `dev` or `master`; full seamless parity remains a multi-phase roadmap)

## 1. Architecture Overview

`arke-ssh://` introduces a headless, on-demand SSH-only peer (`crates/peer`, binary `arke-peer`) that runs over an authenticated SSH `exec` channel's `stdin`/`stdout`, with zero SFTP dependency, zero listening ports, zero persistent daemons, and zero invented cryptography.

### Crate Dependency Direction

```
arke-formats -> arke-core -> arke-peer -> arke-remote -> arke-app
```

- **`arke-peer` (library + `arke-peer` headless binary):** Depends solely on `arke-core`, `flume`, `parking_lot`, `log`, `env_logger`, and `sha2`. Zero GPUI, WGPU, X11, Wayland, or Windows GUI dependencies. Release-fast Linux x86_64 binary size: **4.6 MiB**.
- **`arke-remote` (`ssh_peer.rs`, `hub.rs`, `routing.rs`):** Reuses Arke's audited `russh` TCP/SSH handshake, `KnownHosts` host-key verification, and `SshAuth` (key files, passwords, SSH agents). Opens an SSH `exec` channel (`arke-peer --stdio`) with strict `stdout` (`ChannelMsg::Data`) vs `stderr` (`ChannelMsg::ExtendedData { ext: 1 }`) separation. Also exposes `spawn_process_peer` for system `ssh` stdio adapters.
- **`arke-core` (`remote.rs`, `fs.rs`, `service.rs`):** Adds `Scheme::SshPeer` (`arke-ssh://`, alias `ssh-peer://`), keeping `sftp://` and `ssh://` mapped to `Scheme::Sftp` for full backward compatibility. Extends `Fs` with optional `read_dir_gen`, `cancel_generation`, and `remote_dir_size`; `DirService` propagates navigation generations and cancellation across SSH and caches peer folders with freshness invalidation.
- **`arke-app` (`net_dialog.rs`, `assets.rs`, `explorer/sizes.rs`):** Adds `SSH Peer` in the Add Network Location dialog, persists saved connections in `remote_places`, renders them in dockable panes alongside local folders, and runs remote folder-size scans in the Size column with live incremental progress.

## 2. Wire Protocol & Multiplexing (`arke_peer::proto`)

1. **Stream Preface (`b"ARKEP001"`):** Exchanged by both sides before any length-prefixed frame. Immediately detects login-shell noise, MOTD banners, wrapper notices, or missing binaries (`command not found`) and surfaces captured `stderr` instead of interpreting ASCII text as a frame length.
2. **Bounded Length-Prefixed Binary Frames:** `[u32 LE payload_len][payload]`, strictly capped at `MAX_FRAME = 4 MiB`. Every decoder validates element counts against remaining frame bytes before allocation.
3. **Version & Capability Negotiation (`Hello` / `HelloAck`):** Negotiates `[MIN_PROTOCOL_VERSION..=PROTOCOL_VERSION]` (`v1`), capability bitmask (`CAP_STREAM_LIST | CAP_DIR_SIZE | CAP_WATCH | CAP_ATOMIC_WRITE | CAP_STAT_META | CAP_FILE_OPS`), remote OS (`PeerOs`), `case_folding_default`, and a per-process `session_id` (changes on every reconnect).
4. **Multiplexing, Generations, and Bounded Concurrency:**
   - Every `RequestEnvelope` / `ResponseEnvelope` carries `(req_id, nav_gen)`.
   - Dedicated reader and writer threads on both client and peer prevent slow directory streams or folder-size scans from blocking `Cancel`, `CancelGeneration`, `Ping`, `Stat`, or unrelated panes.
   - Peer workers are concurrency-bounded (`MAX_CONCURRENT_WORKERS = 8`); outbound and streaming channels are bounded (`64` outbound frames, `16` in-flight batches per stream).

## 3. Transport Separation & External Reference Lessons

- **Zed SSH / Remote Client / Worktree lessons:** Transport lifecycle (`PeerClient`) is strictly separated from logical state and watch subscriptions (`ReconnectingPeer`). On transport loss, all in-flight mutating operations fail with `RemoteError::Lost` and are **never** silently replayed. On reconnect, `ReconnectingPeer` bumps `epoch`, re-registers every live logical watch on the new `session_id`, and immediately emits `ChangeEvent::Rescan` to force clean resynchronization without stale delta state.
- **VS Code `diskFileSystemProviderServer.ts` lessons:** All directory watches and staged uploads are strictly session-scoped (`HashMap<u64, WatchGuard>` / `HashMap<u64, SafePartFile>`). When `Unwatch` arrives or SSH `stdin` reaches EOF, the peer drops all watches, aborts/deletes all uncommitted `.arke-part-*` files, cancels active workers, and exits with code `0`. No proprietary Microsoft Remote-SSH dependency is used.

## 4. Platform, Shell Quoting & Deployment Assessment

- **One-time shell boundary:** The remote login shell is touched **only once** per session to exec `arke-peer --stdio`. Every path, Unicode filename (`日本語`, spaces, quotes), and payload thereafter travels as binary UTF-8 frames over `stdin`/`stdout`, eliminating per-operation shell quoting hazards.
- **Cross-shell finding (verified live on Linux + Windows 11):**
  - Bare `arke-peer --stdio` (or a space-free path like `C:/Arke/arke-peer.exe --stdio`) executes identically under POSIX `sh`/`bash`/`zsh`/`fish`, Windows `cmd.exe`, and Windows `PowerShell` (which is the default OpenSSH shell on `asus2025`).
  - Windows paths containing spaces diverge between `cmd.exe` (`"C:\Program Files\..."`) and PowerShell (`& "C:\Program Files\..."`). Installing `arke-peer` on `PATH` (or in a space-free location) avoids shell detection ambiguity; `launch.rs` also rejects CR/LF/NUL injection in all launch arguments.
- **Windows virtual root & paths:** `arke-ssh://user@winhost/` lists logical drive roots (`C:`, `D:`, ...) as directories; `/C:/Users/...` maps cleanly to `C:\Users\...` and back, preserving breadcrumbs and `parent()` traversal.
- **Headless deployment & version mismatch:** `arke-peer` has zero GUI dependencies and runs cleanly in non-interactive headless sessions on both Linux and Windows. Protocol version incompatibility fails cleanly during `Hello` with `WireErrorKind::Unsupported` and diagnostic version ranges.

## 5. License Analysis

| Project | License | Reuse Decision & Rationale |
| --- | --- | --- |
| **Arke** | `AGPL-3.0-only` + Section 7 additional terms (`NOTICE`) | Host project license. All new code in `crates/peer` and `crates/remote` is original under Arke's license. |
| **Zed** (`crates/remote`, `crates/worktree`) | `GPL-3.0-or-later` | **Zero code copied.** Combining GPLv3 code with AGPL-3.0-only + Section 7 terms carries §13/§7 obligations; only architectural concepts (transport vs state resync separation) were applied cleanly. |
| **VS Code** (`diskFileSystemProviderServer.ts`) | `MIT` (Remote-SSH extension is proprietary) | **Zero code copied; zero Remote-SSH dependency.** Only session-scoped watch/cleanup design patterns were applied. |
| **Faro** (`src-tauri/src/transfer/partfile.rs`) | `MIT` | **Zero code copied** (if any Faro source is later reused verbatim, MIT notice must be added to `THIRD_PARTY_NOTICES.md`). We studied `partfile.rs` and implemented a clean, Arke-native `arke_peer::partfile::SafePartFile` tailored to sequential SSH streams. |

## 6. Proof #6 — Safe Partial-File Writer Comparison (Faro vs Arke)

| Dimension | Arke `replace_file` (`core/fs.rs`) | Arke `Remotes::download_file` / `send_file` (`remote/hub.rs`) | Faro `partfile.rs` | New `arke_peer::partfile::SafePartFile` |
| --- | --- | --- | --- | --- |
| **Staging for brand-new files** | Writes to `tmp` first | Writes directly to `dest` (`create_new`), leaving partial files on crash | Always `<name>.faro-part` | Always unique sibling `<name>.arke-part-<pid>-<seq>` |
| **Streaming / bounded RAM** | In-memory `&[u8]` only | Streaming chunks (256 KiB) | Bounded channel (64) + 4 MiB coalescing positioned writes | Sequential streaming chunks, O(1) memory |
| **Durability (`fsync`)** | `sync_all()` before rename | Missing `sync_all()` | `sync_data()` before `place()` | `sync_all()` before atomic placement |
| **Integrity verification** | None | Size check on MTP moves only | Optional SHA-256 over full file | Single-pass streaming SHA-256 verified before placement |
| **Collision handling** | Overwrites `path` | `download_file` overwrites; SFTP `send_file` truncates target in place | `Overwrite`, `Skip`, `Rename` | `FailIfExists` (atomic `hard_link` + unlink fallback) & `Overwrite` (atomic rename) |
| **Cleanup on interrupt/drop** | Caller responsibility | Best-effort `remove_file` | Temp kept for optional `resume` | Automatic RAII `Drop` cleanup (no leftover `.arke-part-*`) |

**Recommendation:** Adopt `arke_peer::partfile::SafePartFile` for both SSH peer uploads and downloads (implemented in this prototype), and later unify `Remotes::download_file` and `Remotes::fetch` onto the same sibling-part + `sync_all` + atomic-placement path (removing `fetch`'s non-atomic `remove_file` before `rename`). Multi-range out-of-order coalescing from Faro is unnecessary over a single multiplexed SSH stream and can remain deferred unless multi-connection parallel range transfers are added later.

## 7. Prototype Proofs, Tests, Measurements & Council Review

- **Base `origin/master` SHA:** `ac1a2d7c8f8d33ffe5c544fd06b24b167f7ab23c`
- **Prototype implementation SHA (`ssh-peer`):** `25f8e8c924c6b9ced6df98c201a1bfd60e65ba33` (followed by this documentation update)

### Automated Test & Lint Verification

| Suite | Command | Result |
| --- | --- | --- |
| `arke-peer` unit & in-memory protocol proofs | `cargo test -p arke-peer` | **21 / 21 PASS** (0.79 s) |
| `arke-core` URL, path-key & archive tests | `cargo test -p arke-core --lib -- remote::tests path::tests` | **25 / 25 PASS** (1 Windows-only ignored) |
| `arke-remote` encrypted `russh` SSH peer proofs + routing | `cargo test -p arke-remote --features arke-core/test-support --lib -- ssh_peer_tests routing::tests` | **11 / 11 PASS** (0.73 s) |
| `arke-app` GPUI SSH peer + SFTP + source/layer/locale/theme checks | `ARKE_UNPORTED=1 cargo test -p arke-app --lib -- --test-threads=1 adds_an_ssh_peer_location adds_an_sftp_location the_routing_fs_passes_everything_on ui_text_comes_from_locales only_what_is_about_servers_asks_for_one ui_code_uses_theme_tokens code_stays_in_its_layer` | **7 / 7 PASS** (13.34 s) |
| Strict pedantic lints (`-D warnings`) | `cargo clippy -p arke-peer -p arke-remote -p arke-core --features arke-core/test-support --all-targets -- -D warnings` | **0 warnings, 0 errors** |

### Live LAN Measurements (Identical 2,000-File & Nested-Tree Disposable Fixtures)

All live proofs ran from `mac-pro` (`Ubuntu 24.04.4 LTS`, `10.239.1.11`) to authorized SPTMP2 hosts over real OpenSSH `exec` stdio (`ssh -T`, no SFTP, no extra listening ports, no persistent daemons), preserving existing host state and deleting all temporary build/fixture directories on exit.

| Metric (identical 2,000-file fixture + 400,000 B 3-file nested tree) | Local baseline (`mac-pro`) | Live OpenSSH `sftp` baseline (`mac-pro -> spzeni1`) | Live SSH Peer Linux (`mac-pro -> spzeni1`, `10.239.1.202`) | Live SSH Peer Windows 11 (`mac-pro -> asus2025`, `10.239.1.137`) |
| --- | --- | --- | --- | --- |
| Cold SSH connect + handshake | — | 764.2 ms | **602.7 ms** (`HelloAck`, `os=Linux`, `caps=0x3f`) | **652.5 ms** (`HelloAck`, `os=Windows`, `caps=0x3f`, `case_folding=true`) |
| 2,000-file listing — time to first batch (256 items) | 1.01 ms (full) | 103.3 ms (no streaming) | **4.7 ms** (22× faster than SFTP) | **3.9 ms** (NTFS `FindFirstFileExW`) |
| 2,000-file listing — completion (8 batches) | 1.01 ms | 103.3 ms | **10.0 ms** (10.3× faster than SFTP) | **5.9 ms** |
| Concurrent `Ping` latency during active 2,000-file stream (Proof #4) | — | N/A | **0.8 ms** | **1.2 ms** |
| Cross-SSH `CancelGeneration` (Proof #1) | — | N/A | **3.3 ms** (stopped at **192 / 2,000** items) | Streamed all 2,000 items in 4.3 ms (< 1 LAN RTT); verified mid-stream cancel in encrypted `russh` test with 45 ms batch delay |
| Remote recursive folder size (Proof #2: 400,000 B, 3 files) | exact match | N/A (requires client walk) | **1.1 ms** (exact `400,000 B`, `3` files, progress emitted) | **1.3 ms** via native `winfs::scan_sizes` (exact `400,000 B`, `3` files, progress emitted) |
| Live filesystem watch + reconnect new `session_id` (Proof #5) | — | N/A | **PASS** (`inotify` event over SSH; new `session_id` on reconnect) | **PASS** (`ReadDirectoryChangesExW` event over SSH; new `session_id` on reconnect; `/` listed `['C:', 'D:', 'E:']`) |
| Safe atomic upload (SHA-256 + collision refusal `Exists`, Proof #6) | — | N/A (truncates in place) | **PASS** (`126,976 B`, `safe_日本語.bin`, SHA-256 verified, `Exists` refused) | **PASS** (`110,592 B`, `win_safe_日本語.bin`, SHA-256 verified, `Exists` refused) |
| Clean EOF teardown (zero leftover daemons / `.arke-part-*`) | — | — | Exit code `0`, `/tmp/arke-peer-live-*` removed | Exit code `0`, `%TEMP%\arke-peer-win-*` removed |
| Headless binary build | — | — | 4.6 MiB (`release-fast`, Linux x86_64) | Built natively on Windows 11 (`rustc 1.100.0-msvc`) in 53.7 s |

### Council Architecture & Code Review Summary

Three independent reviewers audited the architecture, concurrency, security, protocol, and platform portability of `ssh-peer`:

1. **Codex Astra 6.3 (`gpt-6.3-astra`)** — Validated the crate boundaries, `ARKEP001` framing, and transport-vs-resync separation; flagged 10 P0/P1/P2 findings, **all resolved**:
   - Wired real `DirService` `CancelGeneration` across SSH with per-service generation scoping (`wire_generation(service_id, gen)`) so sibling panes sharing a peer never cancel each other.
   - Kept `try_client()` non-blocking (separate `connect_lock` vs `client` pointer mutex) so UI-thread `folds_case()` / `cancel_generation()` never stall on network reconnects.
   - Fixed `download_to` to use `peer_mutate` (no silent mid-stream retry/corruption), `create_empty` to pass `overwrite: false`, `child_key` to preserve remote URL `/` separators and case on Windows, and `sync_folder_sizes` to skip auto-walking Windows drive roots (`C:`, `D:`).
   - Added fail-closed `hard_link` for `CollisionPolicy::FailIfExists`, `ReadHead` `MAX_READ_CHUNK` cap, `MAX_WATCHES`/`MAX_UPLOADS`/`MAX_LIVE_THREADS` bounds, and fatal streaming listing failure instead of caching truncated snapshots as `complete: true`.
2. **AGY Carbon (`Gemini Carbon High`)** — Audited security, path confinement, protocol robustness, and lifecycle teardown; flagged P0/P1/P2 findings, **all resolved**:
   - Fixed `Remotes::disconnect` to clear logical watch guards so `Arc<PeerClient>` drops immediately, guarded `disconnect_if` with `Arc::ptr_eq`, and enforced `HANDSHAKE_TIMEOUT` + protocol version validation.
   - Rejected Windows drive-relative (`C:foo`) and ADS (`a:b`) segments under `--root` plus canonical symlink containment (`verify_within_root` following leaf symlinks for read/write ops while permitting `nofollow` for `stat`/`delete`), blocked `Delete` of physical roots, validated `WireChange` leaf names, and moved watch callbacks to a dedicated dispatch thread.
   - Fixed client reader multiplexing deadlock on stalled streams (`try_send` cancelling only the stalled stream), non-blocking `PeerWatchGuard::drop`, `SafePartFile` UTF-8 160-byte filename truncation + Unix `0o600` mode preservation + `set_modified` before `sync_all`, and upload ack/commit verification.
3. **Grok CLI (`grok-4.7`)** — Audited both Part A (path/partfile/launch/`russh` pump) and Part B (server/client lifecycle and backpressure); surfaced 8 additional concrete lifecycle/backpressure fixes, **all resolved**:
   - Eliminated a potential `serve_stdio` teardown hang on `writer_handle.join()` while detached `peer-commit`/`peer-delete` workers still held `out_tx` clones (bounded `writer_stop` signal + 50 ms poll).
   - Eliminated a potential bidirectional deadlock in `connect_russh_peer`'s `tokio::select!` pump when inbound stdout backpressure filled `in_tx` (`pending_in` + `in_tx.reserve()` keeps outbound `Cancel` frames flowing).
   - Removed inline stdin-thread fallback for `WriteFileCommit`/`Delete` when `thread_cap` is exhausted (explicit `part.abort()` + `Other("peer overloaded")`), distinguished stalled-stream per-request cancellation (`Interrupted`) from transport loss (`BrokenPipe`) so healthy sessions are not torn down, added sticky watch `Rescan` overflow draining, propagated exact `handle_rename` resolve errors, checked canonicalized physical roots in `handle_delete`, validated segments in `resolve_windows_url`, replaced bit-overlapping `next_session_id` with `(pid << 32) | seq`, and checked stderr-drain thread spawn errors in `spawn_process_peer`.

## 8. Implemented Scope vs Explicitly Unimplemented Features

### Implemented in this Prototype
- Standalone headless `arke-peer` binary (`crates/peer`, Linux & Windows)
- Versioned, capability-negotiated, bounded multiplexed wire protocol (`ARKEP001`)
- Native `russh` SSH `exec` transport reusing Arke's `KnownHosts` and `SshAuth` (no SFTP)
- Saved `arke-ssh://` connection in Add Network Location dialog + dockable remote pane
- Streaming batched directory listings with navigation generation propagation & cross-SSH cancel
- Server-side remote recursive folder-size walks with incremental progress & cancel
- Session-scoped directory watches with reconnect watch restoration & `ChangeEvent::Rescan`
- Safe sibling `.arke-part-*` streaming uploads & downloads with SHA-256 integrity, `sync_all`, collision refusal, and no silent mutation replay across reconnects
- Basic remote file operations (`stat`, `read_head`, `mkdir`, `rename`, `delete`, `set_modified`)

### Explicitly Unimplemented (Deferred to Post-Prototype Roadmap)
- Remote content/filename search & remote `arke-indexd` integration
- Remote thumbnail generation / Quick Look media streaming optimization
- Remote file editing & save-back (currently opening downloads a cached copy)
- Recursive tree watches (`watch_tree`) for cross-directory folder-size invalidation
- Direct peer-to-peer cross-machine transfers (currently routed through client)
- Automatic peer binary bootstrap / deployment & upgrade flow over SSH
- Pause/resume across disconnects for multi-gigabyte transfers (`.arke-part` resume manifests)

## 9. Roadmap to Seamless Parity

1. **Phase 1 — Promotion & Hardening:** Add automatic peer binary discovery/version check UX, surface peer connection/reconnect status chip in the pane header, and unify `Remotes::download_file`/`fetch` onto `SafePartFile`.
2. **Phase 2 — Preview & Thumbnails:** Add peer-side thumbnail decoding/EXIF head extraction (`CAP_THUMBNAIL`) and range-seekable `ReadSeek` handles so Quick Look and image grids avoid full-file downloads.
3. **Phase 3 — Search & Index:** Expose streaming server-side filename/content search (`CAP_SEARCH`) backed by the peer's local `arke-core::search` / `arke-indexd` when available.
## 10. Phase 2 — Opt-in `ssh-peers.json`, `sptmp2_network_computers` Compatibility & `SSH Peers` Sidebar

Phase 2 replaces the prototype's Add Network Location entry with a strictly opt-in, config-driven architecture and seamless sidebar UX:

### Disabled-by-Default Guarantee
- Out of the box (no `ssh-peers.json`, `"enabled": false`, invalid JSON, or zero enabled peers), **zero** SSH-peer UI is rendered anywhere (no sidebar section, no Settings › Layout hidden item, no layout-editor block, no `Add Network Location` chip), **zero** background tasks or connections start, and `Remotes::ssh_peer` fails closed with `RemoteError::Unsupported`.
- `ssh-peers.json` is gitignored (`.gitignore`) and discovered strictly from trusted locations (never process CWD):
  1. `ARKE_SSH_PEERS_CONFIG` environment variable (authoritative & exclusive when set),
  2. Arke user roaming config file (`%APPDATA%\Arke\ssh-peers.json`, `$XDG_CONFIG_HOME/arke/ssh-peers.json`, or portable `data/ssh-peers.json`),
  3. `<exe_dir>/ssh-peers.json`.

### Example `ssh-peers.json` (`version: 1`)
```json
{
  "version": 1,
  "enabled": true,
  "default_peer_binary": "arke-peer",
  "default_connect_timeout_secs": 330,
  "peers": [
    {
      "id": "spzeni1",
      "label": "Spzeni Linux",
      "enabled": true,
      "command": "/home/spotco/dev/sptmp2_network_computers/ssh/unix/spzeni.sh",
      "start_path": "/home/spotco",
      "env": { "PYTHONDONTWRITEBYTECODE": "1" }
    },
    {
      "id": "asus2025",
      "label": "Asus Windows 11",
      "enabled": true,
      "command": "E:\\dev\\sptmp2_network_computers\\ssh\\win\\asus2025.bat",
      "peer_binary": "C:/Users/mooto/.local/bin/arke-peer.exe",
      "remote_shell": "auto",
      "env": { "PYTHONDONTWRITEBYTECODE": "1" }
    }
  ]
}
```

### Diagnostics CLI & Integration API
- **`arke --ssh-peers-status`**: Prints JSON diagnostics of trusted config discovery (`env_override`, `roaming_candidate`, `exe_dir_candidate`), active source (`source_kind`, `source_path`), any fail-closed `load_error`, and all resolved peer entries — with zero GUI startup and zero SSH connections.
- **`arke --api '{"v":1,"cmd":"ssh_peers"}'`**: Queries the live running Arke process for the active `SshPeersStore` state (whether the sidebar section is enabled/active, `source_path`, `load_error`, and each peer's live connection status/detail/OS).

### `sptmp2_network_computers` & Hardening Highlights
- **Server-first `ARKEP001` handshake + byte-accurate KMP preamble scanner (`crates/peer/src/proto.rs`, `client.rs`):** Scans past arbitrary `interactive_ssh.py` Wake-on-LAN / readiness stdout lines before sending the client's `ARKEP001` + `Hello`, streaming live sanitized status lines into `PeerConnState::Connecting { detail }` -> `SshPeersStore` / `Explorer` `HeldUp` without letting `probe_host` consume client stdin bytes.
- **Cross-shell Windows quoting (`crates/peer/src/launch.rs`):** Non-bare Windows paths emit a 6-token space-free `powershell.exe -NoLogo -NoProfile -NonInteractive -EncodedCommand <base64-utf16le>` script padded with `0..=2` trailing spaces so Base64 contains **zero `=` characters** (safe through Windows `.bat` `cmd.exe` `%2..%9` forwarding).
- **Process-tree & handle isolation (`crates/remote/src/ssh_peer.rs`):**
  - Unix: dedicated `process_group(0)` with reap-coordinated `SIGTERM`/`SIGKILL` teardown (`-pgid`, zero PGID reuse races).
  - Windows: raw `CreateProcessW` with `CREATE_SUSPENDED | CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP | EXTENDED_STARTUPINFO_PRESENT`, `STARTUPINFOEXW` + `PROC_THREAD_ATTRIBUTE_HANDLE_LIST` whitelisting strictly `[child_stdin, child_stdout, child_stderr]`, parent `ComSpec` preservation, `resolve_windows_executable_no_cwd` (explicit `lpApplicationName`), and `AssignProcessToJobObject(KILL_ON_JOB_CLOSE)` before `ResumeThread`.
- **Safe operations:** Unix handle-relative `openat(O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC)` + `fstatat(AT_SYMLINK_NOFOLLOW)` + `unlinkat` cancellable recursive delete (`crates/peer/src/server.rs`), lossless per-origin coalescing `PeerStateReceiver` (`crates/remote/src/hub.rs`), stderr ANSI/credential redaction, and atomic `SafePartFile` staging on `fetch`.
- **Seamless `SSH Peers` sidebar (`crates/app/src/ssh_peers.rs`, `workspace/sidebar/ssh_peers.rs`):** Renders directly below `Network` when enabled, lazy-connects only on deliberate user action, supports friendly labels in breadcrumbs/tabs/error pages, ID-bounded active highlight (`sp` vs `spzeni1`), right-click menu (`Open in new tab`, `Open in split pane`, `Open in new window`, `Reconnect`, `Disconnect`, `Copy address`), drag-and-drop without drag-hover auto-wake (`DropRole::Tile` + `navigate_spring`), and deterministic Disconnect/Reconnect click ordering.

### Phase 2 Verification & Council Sign-Off
- **Council Design Approval:** Unanimous **3/3 APPROVE** on both Backend & Frontend designs (Grok CLI `grok-4.7`, Codex `gpt-6.3-astra`, AGY Carbon `Gemini Carbon High`).
- **Council Final Code Approval:** **Grok CLI `grok-4.7`** (`BACKEND_VERDICT: APPROVE`, `FRONTEND_VERDICT: APPROVE`) and **AGY Carbon** (`BACKEND_VERDICT: APPROVE`, `FRONTEND_VERDICT: APPROVE`), with all 10 Round-1 findings from **Codex `gpt-6.3-astra`** fixed and verified by tests and re-review (Codex CLI hit its account usage cap prior to Round 2).
- **Temp-Guarded Live Multi-Host Verification (zero files created/modified outside per-computer temp directories, all temp directories deleted on exit):**
  - **Linux (`mac-pro` -> `spzeni1` via real `sptmp2_network_computers/ssh/unix/spzeni.sh`):** Full `Remotes::with_ssh_peers` (`ARKE_SSH_PEERS_CONFIG`) end-to-end roundtrip PASS (1.86 s) — live `interactive_ssh.py` STDOUT preamble captured in `PeerStateReceiver`, `list`, `dir_size` (4096 B), live `watch`, `upload` + atomic `fetch`, `mkdir` + recursive `delete`, `disconnect`, 0 orphan processes.
  - **Windows 11 (`asus2025` native + live `mac-pro` -> `asus2025.sh` -> Windows 11 `arke-peer.exe`):** Native Windows 11 `cargo +1.100.0 test -p arke-peer` (**24/24 PASS**), `cargo +1.100.0 test -p arke-remote -- peer_config ssh_peer::tests` (**7/7 PASS**, including concurrent `.bat` via `ComSpec` + `PROC_THREAD_ATTRIBUTE_HANDLE_LIST` + Job Object), Windows `cargo +1.100.0 clippy --all-targets -- -D warnings` (**0 warnings**), `release-fast` `arke-peer.exe` build, and live `mac-pro` -> `asus2025.sh` -> Windows 11 `arke-peer.exe` roundtrip (**1/1 PASS**, 6.31 s), 0 orphan processes.
