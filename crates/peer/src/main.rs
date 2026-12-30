// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! Headless `arke-peer` binary launched on demand over SSH `exec` stdio.
//!
//! `stdout` carries exclusively length-prefixed binary protocol frames; all logs go to `stderr`
//! via `env_logger`. Exits cleanly with code 0 when `stdin` reaches EOF.

use std::io::Write as _;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use arke_core::fs::RealFs;
use arke_peer::server::{ServerConfig, serve_stdio};

fn main() -> ExitCode {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn"))
        .target(env_logger::Target::Stderr)
        .init();

    let mut args = std::env::args_os().skip(1);
    let mut use_stdio = false;
    let mut root_override: Option<PathBuf> = None;

    while let Some(arg) = args.next() {
        let s = arg.to_string_lossy();
        match s.as_ref() {
            "--stdio" => use_stdio = true,
            "--version" | "-V" => {
                let _ = writeln!(
                    std::io::stderr(),
                    "arke-peer {} (protocol v{})",
                    env!("CARGO_PKG_VERSION"),
                    arke_peer::proto::PROTOCOL_VERSION
                );
                return ExitCode::SUCCESS;
            }
            "--root" => {
                let Some(val) = args.next() else {
                    log::error!("--root requires a directory path");
                    return ExitCode::from(2);
                };
                root_override = Some(PathBuf::from(val));
            }
            other => {
                log::error!("unknown argument: {other}");
                return ExitCode::from(2);
            }
        }
    }

    if !use_stdio {
        log::error!("usage: arke-peer --stdio [--root <dir>]");
        return ExitCode::from(2);
    }

    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let config = ServerConfig {
        root_override,
        inject_delay: None,
    };
    match serve_stdio(stdin, stdout, Arc::new(RealFs), config) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            log::error!("arke-peer exited with error: {err}");
            ExitCode::FAILURE
        }
    }
}
