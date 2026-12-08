//! Wayland XDG GlobalShortcuts portal integration (`ashpd` 0.14) with graceful degradation.

use ashpd::desktop::CreateSessionOptions;
use ashpd::desktop::global_shortcuts::{
    BindShortcutsOptions, GlobalShortcuts, NewShortcut,
};
use ashpd::zbus::export::futures_core::Stream;
use core_types::IpcCommand;
use std::pin::pin;
use std::time::Duration;
use tokio::sync::mpsc;

const PORTAL_TIMEOUT: Duration = Duration::from_secs(3);
const BIND_TIMEOUT: Duration = Duration::from_secs(5);
const SHORTCUT_ID: &str = "toggle-gemini";

/// Returns `true` if the current environment indicates an active Wayland session.
pub fn is_wayland_session() -> bool {
    let session_type = std::env::var("XDG_SESSION_TYPE").ok();
    let wayland_display = std::env::var("WAYLAND_DISPLAY").ok();
    is_wayland_from(session_type.as_deref(), wayland_display.as_deref())
}

pub(crate) fn is_wayland_from(
    session_type: Option<&str>,
    wayland_display: Option<&str>,
) -> bool {
    if session_type
        .map(str::trim)
        .is_some_and(|v| v.eq_ignore_ascii_case("wayland"))
    {
        return true;
    }
    wayland_display
        .map(str::trim)
        .is_some_and(|v| !v.is_empty())
}

/// Converts human-friendly shortcut strings like `"Ctrl+Alt+G"` into XDG GlobalShortcuts
/// preferred trigger syntax (`"CTRL+ALT+g"`).
pub(crate) fn to_xdg_trigger(shortcut: &str) -> String {
    let parts: Vec<String> = shortcut
        .split('+')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|token| match token.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => "CTRL".to_string(),
            "alt" => "ALT".to_string(),
            "shift" => "SHIFT".to_string(),
            "super" | "meta" | "logo" | "win" => "LOGO".to_string(),
            key if key.len() == 1 => key.to_string(),
            _ => token.to_string(),
        })
        .collect();
    if parts.is_empty() {
        "CTRL+ALT+g".to_string()
    } else {
        parts.join("+")
    }
}

/// Registers a global shortcut via `org.freedesktop.portal.GlobalShortcuts` when on Wayland.
///
/// If not running on Wayland, or if the XDG desktop portal is missing/rejects registration,
/// logs a warning to `stderr` and returns `false` without failing application launch.
pub async fn start_global_shortcut(shortcut: &str, tx: mpsc::Sender<IpcCommand>) -> bool {
    if !is_wayland_session() {
        eprintln!(
            "warning: global shortcut '{shortcut}' skipped (not running on Wayland); continuing"
        );
        return false;
    }

    let portal = match tokio::time::timeout(PORTAL_TIMEOUT, GlobalShortcuts::new()).await {
        Ok(Ok(portal)) => portal,
        Ok(Err(err)) => {
            eprintln!("warning: GlobalShortcuts portal unavailable ({err}); continuing without hotkey");
            return false;
        }
        Err(_) => {
            eprintln!("warning: GlobalShortcuts portal timed out; continuing without hotkey");
            return false;
        }
    };

    let session = match tokio::time::timeout(
        PORTAL_TIMEOUT,
        portal.create_session(CreateSessionOptions::default()),
    )
    .await
    {
        Ok(Ok(session)) => session,
        Ok(Err(err)) => {
            eprintln!(
                "warning: failed to create GlobalShortcuts session ({err}); continuing without hotkey"
            );
            return false;
        }
        Err(_) => {
            eprintln!(
                "warning: GlobalShortcuts CreateSession timed out; continuing without hotkey"
            );
            return false;
        }
    };

    let trigger = to_xdg_trigger(shortcut);
    let new_shortcut = NewShortcut::new(SHORTCUT_ID, "Toggle Gemini window")
        .preferred_trigger(Some(trigger.as_str()));

    let bind_req = match tokio::time::timeout(
        BIND_TIMEOUT,
        portal.bind_shortcuts(
            &session,
            &[new_shortcut],
            None,
            BindShortcutsOptions::default(),
        ),
    )
    .await
    {
        Ok(Ok(req)) => req,
        Ok(Err(err)) => {
            eprintln!("warning: failed to bind global shortcut '{shortcut}' ({err}); continuing");
            return false;
        }
        Err(_) => {
            eprintln!("warning: global shortcut binding timed out for '{shortcut}'; continuing");
            return false;
        }
    };

    match bind_req.response() {
        Ok(_resp) => {}
        Err(err) => {
            eprintln!("warning: global shortcut '{shortcut}' rejected by portal ({err}); continuing");
            return false;
        }
    }

    let stream = match portal.receive_activated().await {
        Ok(stream) => stream,
        Err(err) => {
            eprintln!(
                "warning: failed to subscribe to GlobalShortcuts Activated signal ({err}); continuing"
            );
            return false;
        }
    };

    tokio::spawn(async move {
        let _keep_portal = portal;
        let _keep_session = session;
        let mut pinned = pin!(stream);
        loop {
            let next_item = tokio::select! {
                () = tx.closed() => None,
                item = std::future::poll_fn(|cx| pinned.as_mut().poll_next(cx)) => item,
            };
            match next_item {
                Some(activated) if activated.shortcut_id() == SHORTCUT_ID => {
                    if tx.send(IpcCommand::Show).await.is_err() {
                        break;
                    }
                }
                Some(_) => {}
                None => break,
            }
        }
    });

    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wayland_detection_checks_session_type_and_display() {
        assert!(is_wayland_from(Some("wayland"), None));
        assert!(is_wayland_from(Some("Wayland"), None));
        assert!(is_wayland_from(Some("x11"), Some("wayland-0")));
        assert!(!is_wayland_from(Some("x11"), None));
        assert!(!is_wayland_from(None, Some("   ")));
    }

    #[test]
    fn xdg_trigger_conversion_normalizes_modifiers() {
        assert_eq!(to_xdg_trigger("Ctrl+Alt+G"), "CTRL+ALT+g");
        assert_eq!(to_xdg_trigger("Super+Shift+Space"), "LOGO+SHIFT+Space");
        assert_eq!(to_xdg_trigger(""), "CTRL+ALT+g");
    }
}
