# AGENTS.md — Arke (`arke_spotcobuild`)

This repository is the `spotcobuild` fork of Arke (Windows-first GPUI file manager in Rust).
Read [CONTRIBUTING.md](CONTRIBUTING.md), [docs/architecture.md](docs/architecture.md), and [docs/design.md](docs/design.md) for code rules, crate boundaries, and UI token guidelines.

## Fast Build & Test Commands (Use These by Default)

`cargo-nextest` is installed locally and configured in [.config/nextest.toml](.config/nextest.toml). Always use the Cargo aliases in [.cargo/config.toml](.cargo/config.toml) instead of raw `cargo build --release` or `cargo test -p arke-app`:

```powershell
# Fast incremental dev build (~3.75s relink; deps already opt-level = 2, line-tables-only debug)
cargo dev-build

# Fast release-mode trial build (no fat LTO, incremental) — reserve `--release` / `xtask build` for final releases
cargo fast-build

# Focused arke-app tests (parallel process-isolated via cargo-nextest; supports multiple substring filters)
cargo test-fast pane_filter
cargo test-fast pane_filter status_chip source_checks

# Full arke-app library suite (~3,537 tests in ~75s via cargo-nextest)
cargo test-fast

# Focused core / other crate tests
cargo nextest run -p arke-core --lib

# Full workspace test suite
cargo test-all

# Formatting & clippy lints (pre-merge-to-master gate ONLY — do NOT run after every milestone)
cargo fmt --all -- --check
cargo lint
```

### Build & Test Performance Rules

- **Minimal parity testing & pre-merge gate policy:** During feature and milestone iteration, run **only the minimal parity / targeted tests** covering the touched area (e.g., `cargo test-fast <filter>` on Windows with `cargo-nextest`, or `cargo test -p arke-app --lib -- --test-threads=1 <filter>` when `cargo-nextest` is unavailable). Do **not** run the full test suite (`cargo test-fast` unfiltered / `cargo test-all`), full `cargo lint`, or `cargo fmt --all -- --check` after every milestone. Reserve the **full test suite**, full `cargo fmt --all -- --check`, and full `cargo lint` strictly as a **gate before merging to `master`**.
- **Always run `arke-app` tests with `cargo test-fast` / `cargo nextest run`**, never plain `cargo test -p arke-app`:
  - Plain `cargo test` runs tests in one shared process, causing GPUI/UI-thread global collisions and flaky failures unless serialized with `--test-threads=1` (which is 5–10× slower).
  - `cargo-nextest` isolates every test in its own process across all CPU threads and automatically applies [.config/nextest.toml](.config/nextest.toml) timeouts and `heavy` concurrency limits.
- **Keep the default MSVC `link.exe` linker** — do **not** set `CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER=rust-lld` locally. Switching linkers invalidates Cargo's `target/debug` cache (~3 min rebuild) and benchmarked slightly slower on `cargo dev-build` relinks (`4.40s` vs `3.75s` with `link.exe`).
- **Avoid `--release` during feature iteration:** `[profile.release]` uses `lto = "fat"` and `codegen-units = 1`. Use `cargo dev-build` for iteration and `cargo fast-build` (`release-fast`) for release-speed local runs.
