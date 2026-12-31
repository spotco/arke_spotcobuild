// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! Headless SSH-only Arke peer binary, wire protocol, safe atomic file staging, and
//! multiplexed client/server implementation.
//!
//! The peer runs on demand over an authenticated SSH `exec` stdio channel with no SFTP
//! dependency, no listening TCP/UDP ports, and no persistent daemon. Binary protocol frames
//! travel exclusively on `stdin`/`stdout`, while diagnostics go to `stderr`.

#![cfg_attr(
    test,
    expect(clippy::unwrap_used, reason = "a failing test should stop right there")
)]

pub mod client;
pub mod launch;
pub mod partfile;
pub mod path_map;
pub mod proto;
pub mod server;
