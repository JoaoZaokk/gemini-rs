//! StatusNotifierItem (`ksni` 0.3) system tray integration with graceful degradation.

use core_types::IpcCommand;
use ksni::menu::{MenuItem, StandardItem};
use ksni::{Icon, ToolTip, Tray, TrayMethods};
use std::time::Duration;
use tokio::sync::mpsc;

const TRAY_CONNECT_TIMEOUT: Duration = Duration::from_secs(3);

/// System tray item for `gemini-rs` exposing Show / Hide / Quit actions.
#[derive(Debug)]
pub struct GeminiTray {
    tx: mpsc::Sender<IpcCommand>,
}

impl GeminiTray {
    /// Creates a new [`GeminiTray`] forwarding menu activations over `tx`.
    pub fn new(tx: mpsc::Sender<IpcCommand>) -> Self {
        Self { tx }
    }
}

impl Tray for GeminiTray {
    fn id(&self) -> String {
        "gemini-rs".to_string()
    }

    fn title(&self) -> String {
        "Gemini".to_string()
    }

    fn icon_name(&self) -> String {
        "gemini-rs".to_string()
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        vec![default_tray_icon()]
    }

    fn tool_tip(&self) -> ToolTip {
        ToolTip {
            icon_name: "gemini-rs".to_string(),
            icon_pixmap: vec![],
            title: "Gemini".to_string(),
            description: "Google Gemini Desktop Client".to_string(),
        }
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        let _ = self.tx.try_send(IpcCommand::Show);
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        vec![
            StandardItem {
                label: "Show".to_string(),
                activate: Box::new(|this: &mut Self| {
                    let _ = this.tx.try_send(IpcCommand::Show);
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Hide".to_string(),
                activate: Box::new(|this: &mut Self| {
                    let _ = this.tx.try_send(IpcCommand::Hide);
                }),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Quit".to_string(),
                icon_name: "application-exit".to_string(),
                activate: Box::new(|this: &mut Self| {
                    let _ = this.tx.try_send(IpcCommand::Quit);
                }),
                ..Default::default()
            }
            .into(),
        ]
    }
}

/// Generates a crisp 16x16 ARGB32 diamond/sparkle fallback icon so the tray always renders
/// even when no icon theme provides `gemini-rs`.
fn default_tray_icon() -> Icon {
    const SIZE: i32 = 16;
    let mut data = Vec::with_capacity((SIZE * SIZE * 4) as usize);
    let center = 7.5_f32;
    for y in 0..SIZE {
        for x in 0..SIZE {
            let dx = (x as f32 - center).abs();
            let dy = (y as f32 - center).abs();
            let dist = dx + dy;
            if dist <= 6.2 {
                // Soft blue-violet Gemini diamond in ARGB32 network byte order.
                data.extend_from_slice(&[0xff, 0x4b, 0x8b, 0xf5]);
            } else {
                data.extend_from_slice(&[0x00, 0x00, 0x00, 0x00]);
            }
        }
    }
    Icon {
        width: SIZE,
        height: SIZE,
        data,
    }
}

/// Spawns the `StatusNotifierItem` tray service on the session D-Bus.
///
/// Logs a warning to `stderr` and returns `false` if D-Bus or `StatusNotifierWatcher` is
/// unavailable, ensuring graceful degradation without failing application startup.
pub async fn start_tray(tx: mpsc::Sender<IpcCommand>) -> bool {
    let tray = GeminiTray::new(tx.clone());
    match tokio::time::timeout(TRAY_CONNECT_TIMEOUT, tray.spawn()).await {
        Ok(Ok(handle)) => {
            tokio::spawn(async move {
                tx.closed().await;
                handle.shutdown().await;
            });
            true
        }
        Ok(Err(err)) => {
            eprintln!("warning: system tray unavailable ({err}); continuing without tray");
            false
        }
        Err(_) => {
            eprintln!("warning: system tray registration timed out; continuing without tray");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_metadata_and_menu_items_send_commands() {
        let (tx, mut rx) = mpsc::channel(8);
        let mut tray = GeminiTray::new(tx);

        assert_eq!(tray.id(), "gemini-rs");
        assert_eq!(tray.title(), "Gemini");
        assert_eq!(tray.tool_tip().title, "Gemini");
        assert_eq!(tray.icon_pixmap().len(), 1);
        assert_eq!(tray.icon_pixmap()[0].data.len(), 16 * 16 * 4);

        let menu = tray.menu();
        assert_eq!(menu.len(), 4);

        tray.activate(0, 0);
        assert_eq!(rx.try_recv().ok(), Some(IpcCommand::Show));

        for item in menu {
            if let MenuItem::Standard(std_item) = item {
                (std_item.activate)(&mut tray);
            }
        }
        assert_eq!(rx.try_recv().ok(), Some(IpcCommand::Show));
        assert_eq!(rx.try_recv().ok(), Some(IpcCommand::Hide));
        assert_eq!(rx.try_recv().ok(), Some(IpcCommand::Quit));
    }
}
