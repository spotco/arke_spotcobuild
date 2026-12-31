// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! A small SFTP server for tests (russh's own server side) serving a folder on 127.0.0.1, so
//! remote locations can be checked end to end without installing anything.

// The server traits' methods are async; most handlers here do plain file I/O.
#![expect(
    clippy::unwrap_used,
    clippy::unused_async_trait_impl,
    reason = "test support: a failure should stop the test; server trait methods are async but do plain file I/O"
)]

use std::collections::HashMap;
use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use arke_core::remote::RemoteUrl;
use russh::keys::PrivateKey;
use russh::server::{Auth, ChannelOpenHandle, Msg, Session};
use russh::{Channel, ChannelId};
use russh_sftp::protocol::{
    Attrs, Data, File, FileAttributes, Handle, Name, OpenFlags, Status, StatusCode, Version,
};

/// The only account.
pub const USER: &str = "arke";
/// Its password.
pub const PASSWORD: &str = "correct horse";

struct Ssh {
    root: PathBuf,
    channels: HashMap<ChannelId, Channel<Msg>>,
    peer_delay: Option<std::time::Duration>,
    /// When set, the server drops active SSH peer channels once flipped (for disconnect tests).
    drop_peers: Option<Arc<std::sync::atomic::AtomicBool>>,
    /// Number of `exec_request` peer sessions launched (observable by tests).
    peer_sessions: Option<Arc<std::sync::atomic::AtomicUsize>>,
}

/// Optional fault/latency knobs for [`serve_ssh_peer_with`].
#[derive(Clone, Default)]
pub struct PeerServerOptions {
    /// Artificial delay per streamed listing batch / folder-size step.
    pub inject_delay: Option<std::time::Duration>,
    /// Flipping this to `true` forcibly drops active peer channels to simulate network loss.
    pub drop_peers: Option<Arc<std::sync::atomic::AtomicBool>>,
    /// Counter incremented every time a client opens a new SSH peer `exec` session.
    pub peer_sessions: Option<Arc<std::sync::atomic::AtomicUsize>>,
}

impl russh::server::Handler for Ssh {
    type Error = russh::Error;

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        Ok(if user == USER && password == PASSWORD {
            Auth::Accept
        } else {
            Auth::reject()
        })
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: ChannelOpenHandle,
        _: &mut Session,
    ) -> Result<(), Self::Error> {
        self.channels.insert(channel.id(), channel);
        reply.accept().await;
        Ok(())
    }

    async fn subsystem_request(
        &mut self,
        id: ChannelId,
        name: &str,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        match self.channels.remove(&id) {
            Some(channel) if name == "sftp" => {
                session.channel_success(id)?;
                let sftp = Sftp {
                    root: self.root.clone(),
                    handles: HashMap::new(),
                    next: 0,
                };
                russh_sftp::server::run(channel.into_stream(), sftp).await;
            }
            _ => session.channel_failure(id)?,
        }
        Ok(())
    }

    async fn exec_request(
        &mut self,
        id: ChannelId,
        data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        let cmd = String::from_utf8_lossy(data);
        let Some(mut channel) = self.channels.remove(&id) else {
            session.channel_failure(id)?;
            return Ok(());
        };
        if !cmd.contains("arke-peer") || !cmd.contains("--stdio") {
            let _ = channel
                .extended_data(1, b"unknown exec command\n".as_slice())
                .await;
            let _ = channel.exit_status(127).await;
            let _ = channel.close().await;
            session.channel_success(id)?;
            return Ok(());
        }
        if let Some(counter) = &self.peer_sessions {
            counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        session.channel_success(id)?;

        let root = self.root.clone();
        let delay = self.peer_delay;
        let drop_flag = self.drop_peers.clone();
        let (c2s_tx, c2s_rx) = tokio::sync::mpsc::channel::<Vec<u8>>(64);
        let (s2c_tx, s2c_rx) = flume::bounded::<Vec<u8>>(64);

        // Run the real headless `arke-peer` server loop on a background thread.
        std::thread::spawn(move || {
            let reader = TestPipeReader {
                rx: c2s_rx,
                buf: Vec::new(),
                pos: 0,
            };
            let writer = TestPipeWriter { tx: s2c_tx };
            let cfg = arke_peer::server::ServerConfig {
                root_override: Some(root),
                inject_delay: delay,
            };
            let _ = arke_peer::server::serve_stdio(
                reader,
                writer,
                Arc::new(arke_core::fs::RealFs),
                cfg,
            );
        });

        // Pump bytes between the encrypted SSH channel and the peer server thread.
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(std::time::Duration::from_millis(20));
            loop {
                tokio::select! {
                    msg = channel.wait() => {
                        match msg {
                            Some(russh::ChannelMsg::Data { data }) => {
                                if c2s_tx.send(data.to_vec()).await.is_err() {
                                    break;
                                }
                            }
                            Some(russh::ChannelMsg::Eof | russh::ChannelMsg::Close) | None => {
                                break;
                            }
                            Some(_) => {}
                        }
                    }
                    out = s2c_rx.recv_async() => {
                        if let Ok(bytes) = out {
                            if channel.data(&bytes[..]).await.is_err() {
                                break;
                            }
                        } else {
                            let _ = channel.eof().await;
                            let _ = channel.exit_status(0).await;
                            let _ = channel.close().await;
                            break;
                        }
                    }
                    _ = ticker.tick() => {
                        if drop_flag
                            .as_ref()
                            .is_some_and(|f| f.load(std::sync::atomic::Ordering::Acquire))
                        {
                            let _ = channel.close().await;
                            break;
                        }
                    }
                }
            }
        });
        Ok(())
    }
}

struct TestPipeReader {
    rx: tokio::sync::mpsc::Receiver<Vec<u8>>,
    buf: Vec<u8>,
    pos: usize,
}

impl std::io::Read for TestPipeReader {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        while self.pos >= self.buf.len() {
            match self.rx.blocking_recv() {
                Some(chunk) => {
                    self.buf = chunk;
                    self.pos = 0;
                }
                None => return Ok(0),
            }
        }
        let avail = &self.buf[self.pos..];
        let n = avail.len().min(out.len());
        out[..n].copy_from_slice(&avail[..n]);
        self.pos += n;
        Ok(n)
    }
}

struct TestPipeWriter {
    tx: flume::Sender<Vec<u8>>,
}

impl std::io::Write for TestPipeWriter {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        if data.is_empty() {
            return Ok(0);
        }
        self.tx
            .send(data.to_vec())
            .map_err(|_closed| std::io::Error::new(std::io::ErrorKind::BrokenPipe, "closed"))?;
        Ok(data.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

enum Open {
    File(std::fs::File),
    Dir(Option<Vec<File>>),
}

struct Sftp {
    root: PathBuf,
    handles: HashMap<String, Open>,
    next: u32,
}

fn ok(id: u32) -> Status {
    Status {
        id,
        status_code: StatusCode::Ok,
        error_message: "Ok".into(),
        language_tag: "en-US".into(),
    }
}

fn code(err: &std::io::Error) -> StatusCode {
    match err.kind() {
        std::io::ErrorKind::NotFound => StatusCode::NoSuchFile,
        std::io::ErrorKind::PermissionDenied => StatusCode::PermissionDenied,
        _ => StatusCode::Failure,
    }
}

impl Sftp {
    fn local(&self, path: &str) -> PathBuf {
        let mut out = self.root.clone();
        for part in path.split('/').filter(|p| !p.is_empty() && *p != ".") {
            out.push(part);
        }
        out
    }

    fn handle(&mut self, open: Open) -> String {
        self.next += 1;
        let h = self.next.to_string();
        self.handles.insert(h.clone(), open);
        h
    }
}

fn attrs(path: &Path) -> Result<FileAttributes, StatusCode> {
    let meta = std::fs::symlink_metadata(path).map_err(|e| code(&e))?;
    Ok(FileAttributes::from(&meta))
}

impl russh_sftp::server::Handler for Sftp {
    type Error = StatusCode;

    fn unimplemented(&self) -> Self::Error {
        StatusCode::OpUnsupported
    }

    async fn init(&mut self, _: u32, _: HashMap<String, String>) -> Result<Version, Self::Error> {
        Ok(Version::new())
    }

    async fn open(
        &mut self,
        id: u32,
        filename: String,
        flags: OpenFlags,
        _: FileAttributes,
    ) -> Result<Handle, Self::Error> {
        let path = self.local(&filename);
        let file = std::fs::File::options()
            .read(flags.contains(OpenFlags::READ))
            .write(flags.contains(OpenFlags::WRITE))
            .create(flags.contains(OpenFlags::CREATE))
            .truncate(flags.contains(OpenFlags::TRUNCATE))
            .open(path)
            .map_err(|e| code(&e))?;
        Ok(Handle {
            id,
            handle: self.handle(Open::File(file)),
        })
    }

    async fn close(&mut self, id: u32, handle: String) -> Result<Status, Self::Error> {
        self.handles.remove(&handle);
        Ok(ok(id))
    }

    async fn read(
        &mut self,
        id: u32,
        handle: String,
        offset: u64,
        len: u32,
    ) -> Result<Data, Self::Error> {
        let Some(Open::File(file)) = self.handles.get_mut(&handle) else {
            return Err(StatusCode::Failure);
        };
        file.seek(SeekFrom::Start(offset)).map_err(|e| code(&e))?;
        let mut data = vec![0; len as usize];
        let n = file.read(&mut data).map_err(|e| code(&e))?;
        if n == 0 {
            return Err(StatusCode::Eof);
        }
        data.truncate(n);
        Ok(Data { id, data })
    }

    async fn write(
        &mut self,
        id: u32,
        handle: String,
        offset: u64,
        data: Vec<u8>,
    ) -> Result<Status, Self::Error> {
        let Some(Open::File(file)) = self.handles.get_mut(&handle) else {
            return Err(StatusCode::Failure);
        };
        file.seek(SeekFrom::Start(offset)).map_err(|e| code(&e))?;
        file.write_all(&data).map_err(|e| code(&e))?;
        Ok(ok(id))
    }

    async fn setstat(
        &mut self,
        id: u32,
        path: String,
        attrs: FileAttributes,
    ) -> Result<Status, Self::Error> {
        if attrs.mtime.is_some() {
            let time = attrs.modified().map_err(|e| code(&e))?;
            arke_core::fs::set_modified(&self.local(&path), time).map_err(|e| code(&e))?;
        }
        Ok(ok(id))
    }

    async fn lstat(&mut self, id: u32, path: String) -> Result<Attrs, Self::Error> {
        Ok(Attrs {
            id,
            attrs: attrs(&self.local(&path))?,
        })
    }

    async fn stat(&mut self, id: u32, path: String) -> Result<Attrs, Self::Error> {
        self.lstat(id, path).await
    }

    async fn fstat(&mut self, id: u32, handle: String) -> Result<Attrs, Self::Error> {
        let Some(Open::File(file)) = self.handles.get(&handle) else {
            return Err(StatusCode::Failure);
        };
        let meta = file.metadata().map_err(|e| code(&e))?;
        Ok(Attrs {
            id,
            attrs: FileAttributes::from(&meta),
        })
    }

    async fn opendir(&mut self, id: u32, path: String) -> Result<Handle, Self::Error> {
        let dir = self.local(&path);
        let mut files = Vec::new();
        for item in std::fs::read_dir(&dir).map_err(|e| code(&e))? {
            let item = item.map_err(|e| code(&e))?;
            files.push(File::new(
                item.file_name().to_string_lossy(),
                attrs(&item.path())?,
            ));
        }
        Ok(Handle {
            id,
            handle: self.handle(Open::Dir(Some(files))),
        })
    }

    async fn readdir(&mut self, id: u32, handle: String) -> Result<Name, Self::Error> {
        match self.handles.get_mut(&handle) {
            Some(Open::Dir(files)) => match files.take() {
                Some(files) if !files.is_empty() => Ok(Name { id, files }),
                _ => Err(StatusCode::Eof),
            },
            _ => Err(StatusCode::Failure),
        }
    }

    async fn remove(&mut self, id: u32, filename: String) -> Result<Status, Self::Error> {
        std::fs::remove_file(self.local(&filename)).map_err(|e| code(&e))?;
        Ok(ok(id))
    }

    async fn mkdir(
        &mut self,
        id: u32,
        path: String,
        _: FileAttributes,
    ) -> Result<Status, Self::Error> {
        std::fs::create_dir(self.local(&path)).map_err(|e| code(&e))?;
        Ok(ok(id))
    }

    async fn rmdir(&mut self, id: u32, path: String) -> Result<Status, Self::Error> {
        std::fs::remove_dir(self.local(&path)).map_err(|e| code(&e))?;
        Ok(ok(id))
    }

    async fn realpath(&mut self, id: u32, path: String) -> Result<Name, Self::Error> {
        let url = RemoteUrl::from_path(Path::new(&format!("sftp://h/{path}"))).unwrap();
        Ok(Name {
            id,
            files: vec![File::dummy(url.path)],
        })
    }

    async fn rename(
        &mut self,
        id: u32,
        oldpath: String,
        newpath: String,
    ) -> Result<Status, Self::Error> {
        std::fs::rename(self.local(&oldpath), self.local(&newpath)).map_err(|e| code(&e))?;
        Ok(ok(id))
    }
}

/// Serves `root` over SFTP and SSH `exec` (`arke-peer --stdio`) on 127.0.0.1; returns the port.
/// The host key comes from `seed`.
pub fn serve_sftp(root: PathBuf, seed: u8) -> u16 {
    let key = russh::keys::ssh_key::private::Ed25519Keypair::from_seed(&[seed; 32]);
    serve_with(
        root,
        key.into(),
        russh::Preferred::DEFAULT,
        PeerServerOptions::default(),
    )
}

/// Serves `root` over real encrypted SSH `exec` (`arke-peer --stdio`) with custom fault/latency
/// options; returns the listening port on 127.0.0.1.
pub fn serve_ssh_peer_with(root: PathBuf, seed: u8, options: PeerServerOptions) -> u16 {
    let key = russh::keys::ssh_key::private::Ed25519Keypair::from_seed(&[seed; 32]);
    serve_with(root, key.into(), russh::Preferred::DEFAULT, options)
}

/// [`serve_sftp`] with an RSA host key alone, made for the test; with `sha1`, one it signs with in
/// SHA-1 only, as old servers do.
pub fn serve_sftp_rsa(root: PathBuf, sha1: bool) -> u16 {
    let rsa = |hash| russh::keys::Algorithm::Rsa { hash };
    let key = PrivateKey::random(&mut russh::keys::key::safe_rng(), rsa(None)).unwrap();
    let mut offered = russh::Preferred::DEFAULT;
    if sha1 {
        offered.key = vec![rsa(None)].into();
    }
    serve_with(root, key, offered, PeerServerOptions::default())
}

fn serve_with(
    root: PathBuf,
    key: PrivateKey,
    preferred: russh::Preferred,
    options: PeerServerOptions,
) -> u16 {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async move {
            let config = Arc::new(russh::server::Config {
                keys: vec![key],
                preferred,
                auth_rejection_time: std::time::Duration::from_millis(10),
                auth_rejection_time_initial: Some(std::time::Duration::ZERO),
                ..Default::default()
            });
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            tx.send(listener.local_addr().unwrap().port()).unwrap();
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                let handler = Ssh {
                    root: root.clone(),
                    channels: HashMap::new(),
                    peer_delay: options.inject_delay,
                    drop_peers: options.drop_peers.clone(),
                    peer_sessions: options.peer_sessions.clone(),
                };
                let config = Arc::clone(&config);
                tokio::spawn(async move {
                    if let Ok(session) = russh::server::run_stream(config, stream, handler).await {
                        let _ = session.await;
                    }
                });
            }
        });
    });
    rx.recv().unwrap()
}
