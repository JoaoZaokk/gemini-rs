//! XDG desktop autostart management (`$XDG_CONFIG_HOME/autostart/gemini-rs.desktop`).

use core_types::{GEMINI_WM_CLASS, GeminiError, Result};
use directories::BaseDirs;
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Requested operation for XDG desktop autostart management.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutostartAction {
    Enable,
    Disable,
    Status,
}

/// Resolves `$XDG_CONFIG_HOME/autostart/gemini-rs.desktop`, checking `XDG_CONFIG_HOME` first
/// and falling back to [`BaseDirs`].
pub fn autostart_desktop_path() -> PathBuf {
    let xdg = std::env::var("XDG_CONFIG_HOME").ok();
    let base = BaseDirs::new().map(|dirs| dirs.config_dir().to_path_buf());
    autostart_desktop_path_from(xdg.as_deref(), base.as_deref())
}

/// Pure helper resolving the autostart `.desktop` path from explicit overrides.
pub(crate) fn autostart_desktop_path_from(
    xdg_config_home: Option<&str>,
    base_config_dir: Option<&Path>,
) -> PathBuf {
    let root = xdg_config_home
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| base_config_dir.map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from(".config"));
    root.join("autostart").join("gemini-rs.desktop")
}

/// Enables, disables, or queries XDG autostart at [`autostart_desktop_path`].
///
/// Returns `true` if autostart is enabled after the action, or `false` if disabled.
pub fn manage_autostart(action: AutostartAction, exe_path: Option<&Path>) -> Result<bool> {
    let desktop_path = autostart_desktop_path();
    manage_autostart_at(&desktop_path, action, exe_path)
}

/// Enables, disables, or queries XDG autostart at an explicit `.desktop` file path.
///
/// Writes atomically via a same-directory temporary file and `rename` with Unix mode `0o600`.
pub fn manage_autostart_at(
    desktop_path: &Path,
    action: AutostartAction,
    exe_path: Option<&Path>,
) -> Result<bool> {
    match action {
        AutostartAction::Status => Ok(desktop_path.is_file()),
        AutostartAction::Disable => {
            match fs::remove_file(desktop_path) {
                Ok(()) => Ok(false),
                Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
                Err(err) => Err(GeminiError::Io(err)),
            }
        }
        AutostartAction::Enable => {
            let resolved_exe = match exe_path {
                Some(path) => path.to_path_buf(),
                None => std::env::current_exe()?,
            };
            let content = render_desktop_entry(&resolved_exe);
            write_file_atomic_0600(desktop_path, content.as_bytes())?;
            Ok(true)
        }
    }
}

fn render_desktop_entry(exe_path: &Path) -> String {
    let exec_value = format_desktop_exec(exe_path);
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Version=1.0\n\
         Name=Gemini\n\
         Comment=Google Gemini Desktop Client\n\
         Exec={exec_value}\n\
         Icon=gemini-rs\n\
         Terminal=false\n\
         Categories=Network;WebBrowser;\n\
         StartupNotify=true\n\
         StartupWMClass={GEMINI_WM_CLASS}\n\
         X-GNOME-Autostart-enabled=true\n"
    )
}

fn format_desktop_exec(exe_path: &Path) -> String {
    let raw = exe_path.to_string_lossy();
    let needs_quoting = raw.chars().any(|c| {
        c.is_whitespace() || matches!(c, '"' | '\'' | '\\' | '$' | '`' | '>' | '<' | '~' | '|' | '&' | ';' | '(' | ')' | '*' | '?' | '#')
    });
    if !needs_quoting {
        return raw.into_owned();
    }

    let mut quoted = String::with_capacity(raw.len() + 4);
    quoted.push('"');
    for ch in raw.chars() {
        match ch {
            '"' | '\\' | '$' | '`' => {
                quoted.push('\\');
                quoted.push(ch);
            }
            _ => quoted.push(ch),
        }
    }
    quoted.push('"');
    quoted
}

fn write_file_atomic_0600(target: &Path, bytes: &[u8]) -> Result<()> {
    let parent = target.parent().ok_or_else(|| {
        GeminiError::InvalidConfig(format!(
            "autostart path '{}' has no parent directory",
            target.display()
        ))
    })?;
    fs::create_dir_all(parent)?;

    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("gemini-rs.desktop");
    let tmp_path = parent.join(format!(".{file_name}.tmp.{pid}.{nanos}.{seq}"));

    let write_result = (|| -> std::io::Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o600))?;
        fs::rename(&tmp_path, target)?;
        Ok(())
    })();

    if let Err(err) = write_result {
        let _ = fs::remove_file(&tmp_path);
        return Err(GeminiError::Io(err));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unique_temp_dir(prefix: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock")
            .as_nanos();
        let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!("{prefix}-{}-{nanos}-{seq}", std::process::id()))
    }

    #[test]
    fn autostart_path_prefers_xdg_config_home() {
        let with_xdg = autostart_desktop_path_from(
            Some("/tmp/xdg-cfg-test"),
            Some(Path::new("/home/user/.config")),
        );
        assert_eq!(
            with_xdg,
            PathBuf::from("/tmp/xdg-cfg-test/autostart/gemini-rs.desktop")
        );

        let fallback = autostart_desktop_path_from(None, Some(Path::new("/home/user/.config")));
        assert_eq!(
            fallback,
            PathBuf::from("/home/user/.config/autostart/gemini-rs.desktop")
        );
    }

    #[test]
    fn autostart_enable_status_disable_atomic_and_0600() {
        let temp_root = unique_temp_dir("gemini-os-linux-autostart");
        let desktop_path = temp_root.join("autostart").join("gemini-rs.desktop");
        let fake_exe = Path::new("/usr/local/bin/gemini-rs");

        assert!(
            !manage_autostart_at(&desktop_path, AutostartAction::Status, None)
                .expect("status before enable")
        );

        let enabled = manage_autostart_at(&desktop_path, AutostartAction::Enable, Some(fake_exe))
            .expect("enable autostart");
        assert!(enabled);
        assert!(desktop_path.is_file());

        let meta = fs::metadata(&desktop_path).expect("stat desktop file");
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);

        let contents = fs::read_to_string(&desktop_path).expect("read desktop file");
        assert!(contents.contains("Type=Application"));
        assert!(contents.contains("Exec=/usr/local/bin/gemini-rs"));
        assert!(contents.contains(&format!("StartupWMClass={GEMINI_WM_CLASS}")));

        let entries: Vec<_> = fs::read_dir(desktop_path.parent().expect("parent"))
            .expect("read autostart dir")
            .filter_map(std::result::Result::ok)
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries, vec!["gemini-rs.desktop".to_string()]);

        assert!(
            manage_autostart_at(&desktop_path, AutostartAction::Status, None)
                .expect("status after enable")
        );

        let disabled = manage_autostart_at(&desktop_path, AutostartAction::Disable, None)
            .expect("disable autostart");
        assert!(!disabled);
        assert!(!desktop_path.exists());
        assert!(
            !manage_autostart_at(&desktop_path, AutostartAction::Status, None)
                .expect("status after disable")
        );
        assert!(
            !manage_autostart_at(&desktop_path, AutostartAction::Disable, None)
                .expect("idempotent disable")
        );

        let _ = fs::remove_dir_all(&temp_root);
    }

    #[test]
    fn desktop_exec_quotes_spaces() {
        assert_eq!(
            format_desktop_exec(Path::new("/opt/gemini rs/bin/gemini-rs")),
            "\"/opt/gemini rs/bin/gemini-rs\""
        );
    }
}
