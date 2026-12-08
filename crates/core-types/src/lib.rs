#![forbid(unsafe_code)]

//! Shared domain types, IPC messages, capability contracts, and errors for `gemini-rs`.

use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;

/// Official Google Gemini web application URL.
pub const GEMINI_APP_URL: &str = "https://gemini.google.com/app";

/// Canonical Linux window class / Wayland `app_id` emitted by Chromium `--app=`
/// for [`GEMINI_APP_URL`] with its default profile directory (`Default`).
///
/// Under native Wayland, Chromium ignores `--class=` for `--app=` windows and
/// sets `xdg_toplevel.app_id` to `chrome-gemini.google.com__app-Default`.
/// Passing the same identifier to `--class=` keeps X11 `WM_CLASS` aligned with
/// `StartupWMClass` in `gemini-rs.desktop`.
pub const GEMINI_WM_CLASS: &str = "chrome-gemini.google.com__app-Default";

/// Hardware performance tier used to calibrate Chromium/CEF runtime flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tier {
    Poor,
    Normal,
    High,
}

impl fmt::Display for Tier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            Self::Poor => "poor",
            Self::Normal => "normal",
            Self::High => "high",
        };
        f.write_str(s)
    }
}

impl FromStr for Tier {
    type Err = GeminiError;

    fn from_str(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "poor" => Ok(Self::Poor),
            "normal" => Ok(Self::Normal),
            "high" => Ok(Self::High),
            other => Err(GeminiError::InvalidConfig(format!(
                "invalid tier '{other}': expected poor, normal, or high"
            ))),
        }
    }
}

/// Detected GPU vendor from sysfs / DRM / driver entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GpuVendor {
    Nvidia,
    Amd,
    Intel,
    #[default]
    Unknown,
}

impl fmt::Display for GpuVendor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            Self::Nvidia => "nvidia",
            Self::Amd => "amd",
            Self::Intel => "intel",
            Self::Unknown => "unknown",
        };
        f.write_str(s)
    }
}

/// Active Linux graphical session type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GraphicsSession {
    Wayland,
    X11,
    Headless,
    #[default]
    Unknown,
}

impl fmt::Display for GraphicsSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            Self::Wayland => "wayland",
            Self::X11 => "x11",
            Self::Headless => "headless",
            Self::Unknown => "unknown",
        };
        f.write_str(s)
    }
}

/// Probed host hardware and session metadata.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct HwInfo {
    pub ram_total_mib: u64,
    pub threads: usize,
    pub simd_ok: bool,
    pub vram_mib: Option<u64>,
    pub igpu: bool,
    pub mem_psi_avg10: f32,
    pub gpu_vendor: GpuVendor,
    pub gpu_vendors: Vec<GpuVendor>,
    pub cgroup_cpu_limit: Option<usize>,
    pub cgroup_memory_max_mib: Option<u64>,
    pub session: GraphicsSession,
    pub wayland_display: Option<String>,
    pub on_ac_power: Option<bool>,
}

/// Browser profile isolation mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProfileMode {
    Shared,
    #[default]
    Dedicated,
}

impl fmt::Display for ProfileMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            Self::Shared => "shared",
            Self::Dedicated => "dedicated",
        };
        f.write_str(s)
    }
}

impl FromStr for ProfileMode {
    type Err = GeminiError;

    fn from_str(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "shared" => Ok(Self::Shared),
            "dedicated" => Ok(Self::Dedicated),
            other => Err(GeminiError::InvalidConfig(format!(
                "invalid profile mode '{other}': expected shared or dedicated"
            ))),
        }
    }
}

/// Runtime backend selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BackendKind {
    #[default]
    Auto,
    Chromium,
    Cef,
}

impl fmt::Display for BackendKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            Self::Auto => "auto",
            Self::Chromium => "chromium",
            Self::Cef => "cef",
        };
        f.write_str(s)
    }
}

impl FromStr for BackendKind {
    type Err = GeminiError;

    fn from_str(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" => Ok(Self::Auto),
            "chromium" => Ok(Self::Chromium),
            "cef" => Ok(Self::Cef),
            other => Err(GeminiError::InvalidConfig(format!(
                "invalid backend '{other}': expected auto, chromium, or cef"
            ))),
        }
    }
}

/// Honest runtime capability declaration for a backend/profile combination.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CapabilityReport {
    pub close_to_tray: bool,
    pub isolated_flags_effective: bool,
    pub cdp_supported: bool,
    pub global_shortcut: bool,
    pub tray: bool,
}

/// Contract implemented by execution backends (`backend-chromium`, `backend-cef`).
pub trait Backend {
    /// Returns the backend identifier.
    fn kind(&self) -> BackendKind;

    /// Returns the honest runtime capability report for the requested profile mode.
    fn capabilities(&self, profile_mode: ProfileMode) -> CapabilityReport;
}

/// Resolved launch plan produced before executing a backend.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchPlan {
    pub backend: BackendKind,
    pub executable: PathBuf,
    pub args: Vec<String>,
    pub profile_mode: ProfileMode,
    pub profile_dir: Option<PathBuf>,
    pub tier: Tier,
    pub score: u8,
    pub capabilities: CapabilityReport,
    pub warnings: Vec<String>,
}

/// Single-instance Unix socket IPC commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum IpcCommand {
    Show,
    Hide,
    Status,
    Quit,
}

impl fmt::Display for IpcCommand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            Self::Show => "show",
            Self::Hide => "hide",
            Self::Status => "status",
            Self::Quit => "quit",
        };
        f.write_str(s)
    }
}

impl FromStr for IpcCommand {
    type Err = GeminiError;

    fn from_str(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "show" => Ok(Self::Show),
            "hide" => Ok(Self::Hide),
            "status" => Ok(Self::Status),
            "quit" => Ok(Self::Quit),
            other => Err(GeminiError::InvalidConfig(format!(
                "invalid IPC command '{other}': expected show, hide, status, or quit"
            ))),
        }
    }
}

/// JSON line response returned by the active `gemini-rs` IPC server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IpcResponse {
    pub ok: bool,
    pub status: String,
    pub pid: Option<u32>,
    pub backend: Option<BackendKind>,
    pub tier: Option<Tier>,
    pub message: Option<String>,
}

/// Output structure for `gemini-rs --probe --json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProbeReport {
    pub hw: HwInfo,
    pub tier: Tier,
    pub score: u8,
    pub browsers: Vec<PathBuf>,
    pub cef_available: bool,
    pub capabilities: CapabilityReport,
    pub warnings: Vec<String>,
}

/// Output structure for `gemini-rs --dry-run --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DryRunReport {
    pub backend: BackendKind,
    pub executable: PathBuf,
    pub args: Vec<String>,
    pub profile_mode: ProfileMode,
    pub profile_dir: Option<PathBuf>,
    pub tier: Tier,
    pub score: u8,
    pub capabilities: CapabilityReport,
    pub warnings: Vec<String>,
}

impl From<LaunchPlan> for DryRunReport {
    fn from(plan: LaunchPlan) -> Self {
        Self {
            backend: plan.backend,
            executable: plan.executable,
            args: plan.args,
            profile_mode: plan.profile_mode,
            profile_dir: plan.profile_dir,
            tier: plan.tier,
            score: plan.score,
            capabilities: plan.capabilities,
            warnings: plan.warnings,
        }
    }
}

/// Structured error type shared across workspace crates.
#[derive(Debug)]
pub enum GeminiError {
    InvalidConfig(String),
    BrowserNotFound(String),
    BackendUnavailable(String),
    IpcError(String),
    Io(std::io::Error),
}

impl GeminiError {
    /// Machine-readable error category string for JSON CLI responses.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::InvalidConfig(_) => "invalid_config",
            Self::BrowserNotFound(_) => "browser_not_found",
            Self::BackendUnavailable(_) => "backend_unavailable",
            Self::IpcError(_) => "ipc_error",
            Self::Io(_) => "io_error",
        }
    }

    /// Exit code following CLI convention (`2` for invalid config/options, `1` for runtime/other errors).
    pub fn exit_code(&self) -> u8 {
        match self {
            Self::InvalidConfig(_) => 2,
            _ => 1,
        }
    }
}

/// JSON error envelope emitted when `--json` is passed on failing commands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StructuredError {
    pub kind: String,
    pub message: String,
}

impl From<&GeminiError> for StructuredError {
    fn from(err: &GeminiError) -> Self {
        Self {
            kind: err.kind().to_string(),
            message: err.to_string(),
        }
    }
}

impl fmt::Display for GeminiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfig(msg) => write!(f, "invalid configuration: {msg}"),
            Self::BrowserNotFound(msg) => write!(f, "browser not found: {msg}"),
            Self::BackendUnavailable(msg) => write!(f, "backend unavailable: {msg}"),
            Self::IpcError(msg) => write!(f, "IPC error: {msg}"),
            Self::Io(err) => write!(f, "I/O error: {err}"),
        }
    }
}

impl std::error::Error for GeminiError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            _ => None,
        }
    }
}

impl From<std::io::Error> for GeminiError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err)
    }
}

/// Workspace-wide `Result` alias.
pub type Result<T> = std::result::Result<T, GeminiError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tier_serde_roundtrip() {
        for (tier, expected_json) in [
            (Tier::Poor, "\"poor\""),
            (Tier::Normal, "\"normal\""),
            (Tier::High, "\"high\""),
        ] {
            let json = serde_json::to_string(&tier).expect("serialize Tier");
            assert_eq!(json, expected_json);
            let parsed: Tier = serde_json::from_str(&json).expect("deserialize Tier");
            assert_eq!(parsed, tier);
        }
    }

    #[test]
    fn capability_report_serde_roundtrip() {
        let report = CapabilityReport {
            close_to_tray: false,
            isolated_flags_effective: true,
            cdp_supported: true,
            global_shortcut: false,
            tray: true,
        };
        let json = serde_json::to_string(&report).expect("serialize CapabilityReport");
        let parsed: CapabilityReport =
            serde_json::from_str(&json).expect("deserialize CapabilityReport");
        assert_eq!(parsed, report);
    }

    #[test]
    fn ipc_command_serde_roundtrip() {
        for (cmd, expected_json) in [
            (IpcCommand::Show, "\"show\""),
            (IpcCommand::Hide, "\"hide\""),
            (IpcCommand::Status, "\"status\""),
            (IpcCommand::Quit, "\"quit\""),
        ] {
            let json = serde_json::to_string(&cmd).expect("serialize IpcCommand");
            assert_eq!(json, expected_json);
            let parsed: IpcCommand = serde_json::from_str(&json).expect("deserialize IpcCommand");
            assert_eq!(parsed, cmd);
        }
    }

    #[test]
    fn ipc_response_serde_roundtrip() {
        let resp = IpcResponse {
            ok: true,
            status: "running".to_string(),
            pid: Some(4242),
            backend: Some(BackendKind::Chromium),
            tier: Some(Tier::Normal),
            message: Some("active".to_string()),
        };
        let json = serde_json::to_string(&resp).expect("serialize IpcResponse");
        let parsed: IpcResponse = serde_json::from_str(&json).expect("deserialize IpcResponse");
        assert_eq!(parsed, resp);
    }

    #[test]
    fn dry_run_report_from_launch_plan() {
        let plan = LaunchPlan {
            backend: BackendKind::Chromium,
            executable: PathBuf::from("/usr/bin/chromium"),
            args: vec![format!("--app={GEMINI_APP_URL}")],
            profile_mode: ProfileMode::Dedicated,
            profile_dir: Some(PathBuf::from("/tmp/profile")),
            tier: Tier::High,
            score: 100,
            capabilities: CapabilityReport {
                close_to_tray: false,
                isolated_flags_effective: true,
                cdp_supported: true,
                global_shortcut: false,
                tray: false,
            },
            warnings: vec![],
        };
        let dry_run = DryRunReport::from(plan.clone());
        assert_eq!(dry_run.backend, plan.backend);
        assert_eq!(dry_run.executable, plan.executable);
        assert_eq!(dry_run.args, plan.args);
        assert_eq!(dry_run.tier, plan.tier);
        assert_eq!(dry_run.score, plan.score);
    }
}
