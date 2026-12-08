//! Single-instance Unix domain socket IPC server and client.

use core_types::{GeminiError, IpcCommand, IpcResponse, Result};
use std::fs::{self, DirBuilder};
use std::io::ErrorKind;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};

const IPC_TIMEOUT: Duration = Duration::from_secs(5);

/// Returns the single-instance Unix IPC socket path.
///
/// Uses `$XDG_RUNTIME_DIR/gemini-rs/ipc.sock` when `XDG_RUNTIME_DIR` is set and non-empty,
/// otherwise falls back to `/tmp/gemini-rs-<uid>/ipc.sock`.
pub fn ipc_socket_path() -> PathBuf {
    let xdg_runtime = std::env::var("XDG_RUNTIME_DIR").ok();
    let uid = current_uid();
    ipc_socket_path_from(xdg_runtime.as_deref(), uid)
}

/// Pure helper resolving the IPC socket path from an explicit runtime dir and UID.
pub(crate) fn ipc_socket_path_from(xdg_runtime_dir: Option<&str>, uid: u32) -> PathBuf {
    if let Some(dir) = xdg_runtime_dir.map(str::trim).filter(|s| !s.is_empty()) {
        return PathBuf::from(dir).join("gemini-rs").join("ipc.sock");
    }
    PathBuf::from(format!("/tmp/gemini-rs-{uid}")).join("ipc.sock")
}

/// Reads the current process's real/effective UID without `unsafe`.
pub(crate) fn current_uid() -> u32 {
    if let Ok(meta) = fs::metadata("/proc/self") {
        return meta.uid();
    }
    if let Ok(status) = fs::read_to_string("/proc/self/status")
        && let Some(uid) = parse_uid_from_proc_status(&status)
    {
        return uid;
    }
    0
}

fn parse_uid_from_proc_status(status: &str) -> Option<u32> {
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("Uid:")
            && let Some(first) = rest.split_whitespace().next()
            && let Ok(uid) = first.parse::<u32>()
        {
            return Some(uid);
        }
    }
    None
}

/// RAII guard that removes the Unix IPC socket file on drop or explicit cleanup.
#[derive(Debug)]
pub struct IpcSocketGuard {
    path: PathBuf,
}

impl IpcSocketGuard {
    /// Creates a new cleanup guard for `sock_path`.
    pub fn new(sock_path: impl Into<PathBuf>) -> Self {
        Self {
            path: sock_path.into(),
        }
    }

    /// Returns the guarded socket path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Removes the socket file immediately if it exists.
    pub fn cleanup(&self) {
        let _ = fs::remove_file(&self.path);
    }
}

impl Drop for IpcSocketGuard {
    fn drop(&mut self) {
        self.cleanup();
    }
}

/// Bound Unix IPC listener paired with an automatic [`IpcSocketGuard`].
#[derive(Debug)]
pub struct IpcServer {
    listener: UnixListener,
    guard: IpcSocketGuard,
}

impl IpcServer {
    /// Binds a new IPC server at `sock_path` and arms cleanup on drop.
    pub async fn bind(sock_path: &Path) -> Result<Self> {
        let listener = bind_ipc_server(sock_path).await?;
        Ok(Self {
            listener,
            guard: IpcSocketGuard::new(sock_path),
        })
    }

    /// Accepts a single incoming IPC client connection.
    pub async fn accept(&self) -> Result<UnixStream> {
        let (stream, _) = self.listener.accept().await?;
        Ok(stream)
    }

    /// Returns a reference to the underlying [`UnixListener`].
    pub fn listener(&self) -> &UnixListener {
        &self.listener
    }

    /// Returns the bound socket path.
    pub fn socket_path(&self) -> &Path {
        self.guard.path()
    }

    /// Splits the server into the raw [`UnixListener`] and its [`IpcSocketGuard`].
    pub fn into_parts(self) -> (UnixListener, IpcSocketGuard) {
        (self.listener, self.guard)
    }
}

/// Binds a [`UnixListener`] at `sock_path`, creating its parent directory with mode `0o700`.
///
/// If a stale socket file exists (connection refused), it is removed before binding.
pub async fn bind_ipc_server(sock_path: &Path) -> Result<UnixListener> {
    let parent = sock_path.parent().ok_or_else(|| {
        GeminiError::InvalidConfig(format!(
            "IPC socket path '{}' has no parent directory",
            sock_path.display()
        ))
    })?;

    if !parent.exists() {
        let mut builder = DirBuilder::new();
        builder.recursive(true).mode(0o700);
        builder.create(parent)?;
    }

    if sock_path.exists() {
        match UnixStream::connect(sock_path).await {
            Ok(_) => {
                return Err(GeminiError::IpcError(format!(
                    "another gemini-rs instance is already listening on {}",
                    sock_path.display()
                )));
            }
            Err(err) if err.kind() == ErrorKind::ConnectionRefused => {
                let _ = fs::remove_file(sock_path);
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => return Err(GeminiError::Io(err)),
        }
    }

    let listener = UnixListener::bind(sock_path)?;
    let _ = fs::set_permissions(sock_path, fs::Permissions::from_mode(0o600));
    Ok(listener)
}

/// Sends a single [`IpcCommand`] JSON line to `sock_path` and reads the [`IpcResponse`] JSON line.
pub async fn send_ipc_command(sock_path: &Path, cmd: IpcCommand) -> Result<IpcResponse> {
    let mut stream = UnixStream::connect(sock_path).await?;
    let mut payload = serde_json::to_string(&cmd)
        .map_err(|err| GeminiError::IpcError(format!("failed to serialize IPC command: {err}")))?;
    payload.push('\n');

    tokio::time::timeout(IPC_TIMEOUT, async {
        stream.write_all(payload.as_bytes()).await?;
        stream.flush().await?;

        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line).await?;
        Ok::<String, std::io::Error>(line)
    })
    .await
    .map_err(|_| GeminiError::IpcError("IPC response timed out".to_string()))?
    .map_err(GeminiError::Io)
    .and_then(|line| {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return Err(GeminiError::IpcError(
                "IPC server closed connection without a response".to_string(),
            ));
        }
        serde_json::from_str::<IpcResponse>(trimmed).map_err(|err| {
            GeminiError::IpcError(format!("invalid JSON IPC response '{trimmed}': {err}"))
        })
    })
}

/// Notifies an already-running instance via `Show` if `sock_path` accepts connections.
///
/// If the socket does not exist or refuses connections (stale socket), cleans up any stale
/// socket file and returns `Ok(None)`.
pub async fn try_notify_existing(sock_path: &Path) -> Result<Option<IpcResponse>> {
    match send_ipc_command(sock_path, IpcCommand::Show).await {
        Ok(resp) => Ok(Some(resp)),
        Err(GeminiError::Io(err))
            if matches!(err.kind(), ErrorKind::ConnectionRefused | ErrorKind::NotFound) =>
        {
            match fs::remove_file(sock_path) {
                Ok(()) => {}
                Err(rm_err) if rm_err.kind() == ErrorKind::NotFound => {}
                Err(rm_err) => return Err(GeminiError::Io(rm_err)),
            }
            Ok(None)
        }
        Err(err) => Err(err),
    }
}

/// Reads one JSON-line [`IpcCommand`] from `stream`, invokes `handler`, and writes the JSON-line
/// [`IpcResponse`].
pub async fn handle_ipc_connection<F>(stream: UnixStream, handler: F) -> Result<Option<IpcCommand>>
where
    F: FnOnce(IpcCommand) -> IpcResponse,
{
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);
    let mut line = String::new();

    let n = tokio::time::timeout(IPC_TIMEOUT, reader.read_line(&mut line))
        .await
        .map_err(|_| GeminiError::IpcError("timed out reading IPC request".to_string()))??;
    if n == 0 || line.trim().is_empty() {
        return Ok(None);
    }

    let cmd: IpcCommand = match serde_json::from_str(line.trim()) {
        Ok(cmd) => cmd,
        Err(err) => {
            let err_resp = IpcResponse {
                ok: false,
                status: "error".to_string(),
                pid: Some(std::process::id()),
                backend: None,
                tier: None,
                message: Some(format!("invalid IPC command: {err}")),
            };
            let mut resp_line = serde_json::to_string(&err_resp).map_err(|e| {
                GeminiError::IpcError(format!("failed to serialize error response: {e}"))
            })?;
            resp_line.push('\n');
            write_half.write_all(resp_line.as_bytes()).await?;
            write_half.flush().await?;
            return Err(GeminiError::IpcError(format!(
                "invalid IPC command '{}': {err}",
                line.trim()
            )));
        }
    };

    let resp = handler(cmd);
    let mut resp_line = serde_json::to_string(&resp)
        .map_err(|err| GeminiError::IpcError(format!("failed to serialize IPC response: {err}")))?;
    resp_line.push('\n');
    write_half.write_all(resp_line.as_bytes()).await?;
    write_half.flush().await?;
    Ok(Some(cmd))
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_types::{BackendKind, Tier};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn unique_temp_dir(prefix: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock")
            .as_nanos();
        let seq = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!("{prefix}-{}-{nanos}-{seq}", std::process::id()))
    }

    #[test]
    fn ipc_socket_path_respects_xdg_runtime_dir_and_uid_fallback() {
        assert_eq!(
            ipc_socket_path_from(Some("/run/user/1000"), 1000),
            PathBuf::from("/run/user/1000/gemini-rs/ipc.sock")
        );
        assert_eq!(
            ipc_socket_path_from(Some("  "), 1042),
            PathBuf::from("/tmp/gemini-rs-1042/ipc.sock")
        );
        assert_eq!(
            ipc_socket_path_from(None, 1042),
            PathBuf::from("/tmp/gemini-rs-1042/ipc.sock")
        );
    }

    #[test]
    fn proc_status_uid_parser_works() {
        let sample = "Name:\tgemini-rs\nUmask:\t0022\nUid:\t1000\t1000\t1000\t1000\nGid:\t1000\n";
        assert_eq!(parse_uid_from_proc_status(sample), Some(1000));
        assert!(current_uid() < u32::MAX);
    }

    #[tokio::test]
    async fn ipc_server_client_roundtrip_and_guard_cleanup() {
        let temp_dir = unique_temp_dir("gemini-os-linux-ipc");
        let sock_path = temp_dir.join("ipc.sock");

        {
            let server = IpcServer::bind(&sock_path).await.expect("bind ipc server");
            assert!(sock_path.exists());

            let server_task = tokio::spawn(async move {
                for expected in [IpcCommand::Status, IpcCommand::Show, IpcCommand::Quit] {
                    let stream = server.accept().await.expect("accept");
                    let received = handle_ipc_connection(stream, |cmd| IpcResponse {
                        ok: true,
                        status: cmd.to_string(),
                        pid: Some(std::process::id()),
                        backend: Some(BackendKind::Chromium),
                        tier: Some(Tier::Normal),
                        message: Some(format!("handled {cmd}")),
                    })
                    .await
                    .expect("handle connection");
                    assert_eq!(received, Some(expected));
                }
            });

            for (cmd, expected_status) in [
                (IpcCommand::Status, "status"),
                (IpcCommand::Show, "show"),
                (IpcCommand::Quit, "quit"),
            ] {
                let resp = send_ipc_command(&sock_path, cmd)
                    .await
                    .expect("send ipc command");
                assert!(resp.ok);
                assert_eq!(resp.status, expected_status);
                assert_eq!(resp.backend, Some(BackendKind::Chromium));
                assert_eq!(resp.tier, Some(Tier::Normal));
            }

            server_task.await.expect("server task finished");
        }

        // Guard dropped with server: socket file must be removed.
        assert!(!sock_path.exists());
        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[tokio::test]
    async fn try_notify_existing_cleans_stale_socket_and_detects_live_server() {
        let temp_dir = unique_temp_dir("gemini-os-linux-stale");
        fs::create_dir_all(&temp_dir).expect("mkdir");
        let sock_path = temp_dir.join("ipc.sock");

        // 1. Missing socket returns Ok(None).
        assert!(
            try_notify_existing(&sock_path)
                .await
                .expect("missing socket")
                .is_none()
        );

        // 2. Stale (unbound/closed) Unix socket file is cleaned up and returns Ok(None).
        {
            let _listener = std::os::unix::net::UnixListener::bind(&sock_path).expect("bind std");
        }
        assert!(sock_path.exists());
        assert!(
            try_notify_existing(&sock_path)
                .await
                .expect("stale socket")
                .is_none()
        );
        assert!(!sock_path.exists(), "stale socket must be removed");

        // 3. Active server responds to try_notify_existing with Ok(Some(resp)).
        let server = IpcServer::bind(&sock_path).await.expect("bind live");
        let srv_handle = tokio::spawn(async move {
            let stream = server.accept().await.expect("accept");
            let cmd = handle_ipc_connection(stream, |cmd| IpcResponse {
                ok: true,
                status: "shown".to_string(),
                pid: Some(std::process::id()),
                backend: Some(BackendKind::Chromium),
                tier: Some(Tier::High),
                message: Some(format!("command={cmd}")),
            })
            .await
            .expect("handle");
            assert_eq!(cmd, Some(IpcCommand::Show));
        });

        let notified = try_notify_existing(&sock_path)
            .await
            .expect("notify existing")
            .expect("some response");
        assert!(notified.ok);
        assert_eq!(notified.status, "shown");

        srv_handle.await.expect("join server");
        drop(fs::remove_dir_all(&temp_dir));
    }

    #[tokio::test]
    async fn bind_refuses_while_live_instance_holds_socket() {
        let temp_dir = unique_temp_dir("gemini-os-linux-live-lock");
        fs::create_dir_all(&temp_dir).expect("mkdir");
        let sock_path = temp_dir.join("ipc.sock");

        let _server = IpcServer::bind(&sock_path).await.expect("bind first");
        let Err(err) = IpcServer::bind(&sock_path).await else {
            panic!("second bind must refuse while first is active");
        };
        assert!(matches!(err, GeminiError::IpcError(_)));
        assert!(sock_path.exists(), "live socket must remain intact");

        drop(_server);
        let _ = fs::remove_dir_all(&temp_dir);
    }
}
