#![forbid(unsafe_code)]

//! Linux desktop integration: single-instance Unix socket IPC, SNI tray, XDG portal shortcuts,
//! and XDG autostart management.

use config as _;

pub mod autostart;
pub mod hotkey;
pub mod ipc;
pub mod tray;

pub use autostart::{
    AutostartAction, autostart_desktop_path, manage_autostart, manage_autostart_at,
};
pub use hotkey::{is_wayland_session, start_global_shortcut};
pub use ipc::{
    IpcServer, IpcSocketGuard, bind_ipc_server, handle_ipc_connection, ipc_socket_path,
    send_ipc_command, try_notify_existing,
};
pub use tray::{GeminiTray, start_tray};
