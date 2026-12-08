#![forbid(unsafe_code)]

//! `gemini-rs` CLI binary orchestrating hardware probing, backend planning, and Linux integration.

use clap::{Parser, ValueEnum};
use config::{AppConfig, CliOverrides};
use core_types::{
    Backend, BackendKind, DryRunReport, GeminiError, GraphicsSession, HwInfo, IpcCommand,
    IpcResponse, LaunchPlan, ProbeReport, ProfileMode, Result, StructuredError, Tier,
};
use os_linux::{
    AutostartAction, IpcServer, autostart_desktop_path, handle_ipc_connection, ipc_socket_path,
    manage_autostart, send_ipc_command, start_global_shortcut, start_tray, try_notify_existing,
};
use std::path::PathBuf;
use std::process::ExitCode;
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::mpsc;

#[derive(Debug, Clone, Copy, ValueEnum)]
enum AutostartArg {
    Enable,
    Disable,
    Status,
}

impl From<AutostartArg> for AutostartAction {
    fn from(arg: AutostartArg) -> Self {
        match arg {
            AutostartArg::Enable => Self::Enable,
            AutostartArg::Disable => Self::Disable,
            AutostartArg::Status => Self::Status,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CtlArg {
    Show,
    Hide,
    Status,
    Quit,
}

impl From<CtlArg> for IpcCommand {
    fn from(arg: CtlArg) -> Self {
        match arg {
            CtlArg::Show => Self::Show,
            CtlArg::Hide => Self::Hide,
            CtlArg::Status => Self::Status,
            CtlArg::Quit => Self::Quit,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum BackendArg {
    Auto,
    Chromium,
    Cef,
}

impl From<BackendArg> for BackendKind {
    fn from(arg: BackendArg) -> Self {
        match arg {
            BackendArg::Auto => Self::Auto,
            BackendArg::Chromium => Self::Chromium,
            BackendArg::Cef => Self::Cef,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum ProfileArg {
    Shared,
    Dedicated,
}

impl From<ProfileArg> for ProfileMode {
    fn from(arg: ProfileArg) -> Self {
        match arg {
            ProfileArg::Shared => Self::Shared,
            ProfileArg::Dedicated => Self::Dedicated,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum TierArg {
    Auto,
    Poor,
    Normal,
    High,
}

impl TierArg {
    fn into_override(self) -> Option<Tier> {
        match self {
            Self::Auto => None,
            Self::Poor => Some(Tier::Poor),
            Self::Normal => Some(Tier::Normal),
            Self::High => Some(Tier::High),
        }
    }
}

#[derive(Debug, Parser)]
#[command(
    name = "gemini-rs",
    version,
    about = "100% Rust desktop client for Google Gemini"
)]
struct Cli {
    /// Probe host hardware, tier, browsers, and capabilities, then exit
    #[arg(long)]
    probe: bool,

    /// Resolve launch plan, flags, and capabilities without starting a browser
    #[arg(long)]
    dry_run: bool,

    /// Emit machine-readable JSON for --probe, --dry-run, --autostart, or --ctl
    #[arg(long)]
    json: bool,

    /// Manage XDG desktop autostart ($XDG_CONFIG_HOME/autostart/gemini-rs.desktop)
    #[arg(long, value_enum, value_name = "ACTION")]
    autostart: Option<AutostartArg>,

    /// Send an IPC control command to the active gemini-rs instance
    #[arg(long, value_enum, value_name = "COMMAND")]
    ctl: Option<CtlArg>,

    /// Select execution backend
    #[arg(long, value_enum, value_name = "BACKEND")]
    backend: Option<BackendArg>,

    /// Select browser profile mode
    #[arg(long, value_enum, value_name = "MODE")]
    profile: Option<ProfileArg>,

    /// Override hardware tier calibration
    #[arg(long, value_enum, value_name = "TIER")]
    tier: Option<TierArg>,

    /// Path to Chromium-based browser executable
    #[arg(long, value_name = "PATH")]
    browser: Option<PathBuf>,

    /// Custom dedicated browser profile directory
    #[arg(long, value_name = "PATH")]
    profile_dir: Option<PathBuf>,

    /// Global shortcut key combination (Wayland portal)
    #[arg(long, value_name = "SHORTCUT")]
    shortcut: Option<String>,

    /// Enable --remote-debugging-pipe (dedicated profile only)
    #[arg(long)]
    cdp_pipe: bool,

    /// Explicit V8 --max-old-space-size in MiB
    #[arg(long, value_name = "MB")]
    v8_max_old_space_mb: Option<u32>,

    /// Disable StatusNotifierItem system tray integration
    #[arg(long)]
    no_tray: bool,

    /// Disable global shortcut registration
    #[arg(long)]
    no_hotkey: bool,
}

impl Cli {
    fn to_overrides(&self) -> CliOverrides {
        CliOverrides {
            backend: self.backend.map(Into::into),
            profile: self.profile.map(Into::into),
            tier: self.tier.map(TierArg::into_override),
            browser: self.browser.clone(),
            profile_dir: self.profile_dir.clone(),
            shortcut: self.shortcut.clone(),
            cdp_pipe: self.cdp_pipe.then_some(true),
            v8_max_old_space_mb: self.v8_max_old_space_mb,
            no_tray: self.no_tray.then_some(true),
            no_hotkey: self.no_hotkey.then_some(true),
        }
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    let want_json = cli.json;
    match run(cli).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            if want_json {
                let structured = StructuredError::from(&err);
                if let Ok(json) = serde_json::to_string_pretty(&structured) {
                    eprintln!("{json}");
                } else {
                    eprintln!("error: {err}");
                }
            } else {
                eprintln!("error: {err}");
            }
            ExitCode::from(err.exit_code())
        }
    }
}

async fn run(cli: Cli) -> Result<()> {
    if let Some(action) = cli.autostart {
        return handle_autostart(action.into(), cli.json);
    }

    if let Some(ctl) = cli.ctl {
        return handle_ctl(ctl.into()).await;
    }

    let overrides = cli.to_overrides();
    let cfg = AppConfig::load(&overrides)?;

    if cli.probe {
        return handle_probe(&cfg, cli.json);
    }

    if cli.dry_run {
        return handle_dry_run(&cfg, cli.json);
    }

    run_app(cfg).await
}

fn handle_autostart(action: AutostartAction, json: bool) -> Result<()> {
    let enabled = manage_autostart(action, None)?;
    let path = autostart_desktop_path();
    if json {
        let payload = serde_json::json!({
            "enabled": enabled,
            "path": path,
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&payload)
                .map_err(|e| GeminiError::InvalidConfig(e.to_string()))?
        );
    } else {
        let state = if enabled { "enabled" } else { "disabled" };
        println!("autostart: {state} ({})", path.display());
    }
    Ok(())
}

async fn handle_ctl(cmd: IpcCommand) -> Result<()> {
    let sock_path = ipc_socket_path();
    let resp = send_ipc_command(&sock_path, cmd).await?;
    println!(
        "{}",
        serde_json::to_string_pretty(&resp)
            .map_err(|e| GeminiError::IpcError(format!("failed to format IPC response: {e}")))?
    );
    if !resp.ok {
        return Err(GeminiError::IpcError(
            resp.message
                .unwrap_or_else(|| format!("command '{cmd}' failed")),
        ));
    }
    Ok(())
}

fn handle_probe(cfg: &AppConfig, json: bool) -> Result<()> {
    let hw = probe::probe_hw();
    let (tier, score) = tier::classify(&hw);
    let browsers = backend_chromium::discover_browsers(cfg.browser.as_deref());
    let cef_available = backend_cef::is_cef_available();

    let mut capabilities = match resolve_backend_kind(cfg.backend, cef_available, &browsers) {
        Ok(BackendKind::Cef) => backend_cef::CefBackend.capabilities(cfg.profile),
        _ => backend_chromium::ChromiumBackend.capabilities(cfg.profile),
    };
    capabilities.tray = !cfg.no_tray;
    capabilities.global_shortcut = !cfg.no_hotkey && hw.session == GraphicsSession::Wayland;

    let mut warnings = Vec::new();
    if browsers.is_empty() && !cef_available {
        warnings.push("no supported Chromium browser found and CEF backend is unavailable".into());
    }
    if cfg.profile == ProfileMode::Shared {
        warnings.push(
            "shared profile shares browser process and ignores per-tier memory/process flags when browser is already open"
                .into(),
        );
    }

    let report = ProbeReport {
        hw,
        tier,
        score,
        browsers,
        cef_available,
        capabilities,
        warnings,
    };

    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report)
                .map_err(|e| GeminiError::InvalidConfig(e.to_string()))?
        );
    } else {
        print_probe_text(&report);
    }
    Ok(())
}

fn handle_dry_run(cfg: &AppConfig, json: bool) -> Result<()> {
    let hw = probe::probe_hw();
    let plan = build_launch_plan(cfg, &hw)?;
    let report = DryRunReport::from(plan);

    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report)
                .map_err(|e| GeminiError::InvalidConfig(e.to_string()))?
        );
    } else {
        print_dry_run_text(&report);
    }
    Ok(())
}

fn build_launch_plan(cfg: &AppConfig, hw: &HwInfo) -> Result<LaunchPlan> {
    let (detected_tier, score) = tier::classify(hw);
    let effective_tier = cfg.tier.unwrap_or(detected_tier);
    let browsers = backend_chromium::discover_browsers(cfg.browser.as_deref());
    let cef_available = backend_cef::is_cef_available();
    let target_backend = resolve_backend_kind(cfg.backend, cef_available, &browsers)?;

    let mut plan = match target_backend {
        BackendKind::Chromium | BackendKind::Auto => {
            backend_chromium::plan_launch(cfg, hw, effective_tier, score)?
        }
        BackendKind::Cef => backend_cef::plan_launch(cfg, hw, effective_tier, score)?,
    };

    plan.capabilities.tray = !cfg.no_tray;
    plan.capabilities.global_shortcut = !cfg.no_hotkey && hw.session == GraphicsSession::Wayland;
    Ok(plan)
}

fn resolve_backend_kind(
    requested: BackendKind,
    cef_available: bool,
    browsers: &[PathBuf],
) -> Result<BackendKind> {
    match requested {
        BackendKind::Chromium => Ok(BackendKind::Chromium),
        BackendKind::Cef => {
            backend_cef::CefBackend::ensure_available()?;
            Ok(BackendKind::Cef)
        }
        BackendKind::Auto => {
            if !browsers.is_empty() {
                Ok(BackendKind::Chromium)
            } else if cef_available {
                Ok(BackendKind::Cef)
            } else {
                Err(GeminiError::BrowserNotFound(
                    "no Chromium browser found in PATH/known directories and CEF is unavailable"
                        .to_string(),
                ))
            }
        }
    }
}

async fn run_app(cfg: AppConfig) -> Result<()> {
    let sock_path = ipc_socket_path();
    if let Some(resp) = try_notify_existing(&sock_path).await? {
        eprintln!(
            "gemini-rs is already running (pid={}, status={}); notified existing instance",
            resp.pid
                .map_or_else(|| "unknown".to_string(), |p| p.to_string()),
            resp.status
        );
        return Ok(());
    }

    let hw = probe::probe_hw();
    let mut plan = build_launch_plan(&cfg, &hw)?;

    let ipc_server = IpcServer::bind(&sock_path).await?;
    let (event_tx, mut event_rx) = mpsc::channel::<IpcCommand>(32);

    let (tray_active, hotkey_active) = tokio::join!(
        async {
            if cfg.no_tray {
                false
            } else {
                start_tray(event_tx.clone()).await
            }
        },
        async {
            if cfg.no_hotkey {
                false
            } else {
                start_global_shortcut(&cfg.shortcut, event_tx.clone()).await
            }
        }
    );
    plan.capabilities.tray = tray_active;
    plan.capabilities.global_shortcut = hotkey_active;

    for warning in &plan.warnings {
        eprintln!("warning: {warning}");
    }

    match plan.backend {
        BackendKind::Cef => run_cef_supervisor(&plan, ipc_server, &mut event_rx).await,
        BackendKind::Chromium | BackendKind::Auto => {
            run_chromium_supervisor(&plan, ipc_server, &mut event_rx).await
        }
    }
}

async fn run_cef_supervisor(
    plan: &LaunchPlan,
    ipc_server: IpcServer,
    event_rx: &mut mpsc::Receiver<IpcCommand>,
) -> Result<()> {
    let (cef_tx, cef_rx) = mpsc::channel::<IpcCommand>(32);
    let plan_owned = plan.clone();
    let mut cef_handle =
        tokio::task::spawn_blocking(move || backend_cef::run_cef_app(&plan_owned, cef_rx));
    let mut sigterm = signal(SignalKind::terminate())?;
    let pid = std::process::id();
    let mut cef_result: Option<Result<()>> = None;

    loop {
        tokio::select! {
            join_res = &mut cef_handle => {
                cef_result = Some(join_res.map_err(|err| {
                    GeminiError::BackendUnavailable(format!("CEF runtime task panicked: {err}"))
                })?);
                break;
            }
            accept_res = ipc_server.accept() => {
                match accept_res {
                    Ok(stream) => {
                        let backend = plan.backend;
                        let tier = plan.tier;
                        if let Ok(Some(cmd)) = handle_ipc_connection(stream, |cmd| {
                            build_cef_ipc_response(cmd, pid, backend, tier)
                        }).await {
                            match cmd {
                                IpcCommand::Show | IpcCommand::Hide => {
                                    let _ = cef_tx.send(cmd).await;
                                }
                                IpcCommand::Quit => {
                                    let _ = cef_tx.send(IpcCommand::Quit).await;
                                    break;
                                }
                                IpcCommand::Status => {}
                            }
                        }
                    }
                    Err(err) => {
                        eprintln!("warning: IPC accept error: {err}");
                    }
                }
            }
            Some(cmd) = event_rx.recv() => {
                match cmd {
                    IpcCommand::Show | IpcCommand::Hide => {
                        let _ = cef_tx.send(cmd).await;
                    }
                    IpcCommand::Quit => {
                        let _ = cef_tx.send(IpcCommand::Quit).await;
                        break;
                    }
                    IpcCommand::Status => {}
                }
            }
            _ = tokio::signal::ctrl_c() => {
                let _ = cef_tx.send(IpcCommand::Quit).await;
                break;
            }
            _ = sigterm.recv() => {
                let _ = cef_tx.send(IpcCommand::Quit).await;
                break;
            }
        }
    }

    let final_res = match cef_result {
        Some(res) => res,
        None => {
            drop(cef_tx);
            match tokio::time::timeout(std::time::Duration::from_secs(5), cef_handle).await {
                Ok(Ok(res)) => res,
                Ok(Err(err)) => Err(GeminiError::BackendUnavailable(format!(
                    "CEF runtime task panicked: {err}"
                ))),
                Err(_) => Err(GeminiError::BackendUnavailable(
                    "timed out waiting for CEF runtime shutdown".to_string(),
                )),
            }
        }
    };

    drop(ipc_server);
    final_res
}

async fn run_chromium_supervisor(
    plan: &LaunchPlan,
    ipc_server: IpcServer,
    event_rx: &mut mpsc::Receiver<IpcCommand>,
) -> Result<()> {
    let mut child = backend_chromium::spawn_plan(plan)?;
    let mut sigterm = signal(SignalKind::terminate())?;
    let pid = std::process::id();

    loop {
        tokio::select! {
            status = child.wait() => {
                let exit_status = status?;
                if !exit_status.success() {
                    eprintln!("browser exited with status: {exit_status}");
                }
                break;
            }
            accept_res = ipc_server.accept() => {
                match accept_res {
                    Ok(stream) => {
                        let backend = plan.backend;
                        let tier = plan.tier;
                        if let Ok(Some(cmd)) = handle_ipc_connection(stream, |cmd| {
                            build_chromium_ipc_response(cmd, pid, backend, tier)
                        }).await
                            && cmd == IpcCommand::Quit
                        {
                            terminate_child(&mut child).await;
                            break;
                        }
                    }
                    Err(err) => {
                        eprintln!("warning: IPC accept error: {err}");
                    }
                }
            }
            Some(cmd) = event_rx.recv() => {
                if cmd == IpcCommand::Quit {
                    terminate_child(&mut child).await;
                    break;
                }
            }
            _ = tokio::signal::ctrl_c() => {
                terminate_child(&mut child).await;
                break;
            }
            _ = sigterm.recv() => {
                terminate_child(&mut child).await;
                break;
            }
        }
    }

    drop(ipc_server);
    Ok(())
}

fn build_chromium_ipc_response(
    cmd: IpcCommand,
    pid: u32,
    backend: BackendKind,
    tier: Tier,
) -> IpcResponse {
    match cmd {
        IpcCommand::Status => IpcResponse {
            ok: true,
            status: "running".to_string(),
            pid: Some(pid),
            backend: Some(backend),
            tier: Some(tier),
            message: Some("gemini-rs active".to_string()),
        },
        IpcCommand::Show => IpcResponse {
            ok: true,
            status: "shown".to_string(),
            pid: Some(pid),
            backend: Some(backend),
            tier: Some(tier),
            message: Some("show requested".to_string()),
        },
        IpcCommand::Hide => IpcResponse {
            ok: false,
            status: "unsupported".to_string(),
            pid: Some(pid),
            backend: Some(backend),
            tier: Some(tier),
            message: Some(
                "hide-to-tray is not supported by chromium --app= backend (use CEF backend)"
                    .to_string(),
            ),
        },
        IpcCommand::Quit => IpcResponse {
            ok: true,
            status: "quitting".to_string(),
            pid: Some(pid),
            backend: Some(backend),
            tier: Some(tier),
            message: Some("shutting down".to_string()),
        },
    }
}

fn build_cef_ipc_response(
    cmd: IpcCommand,
    pid: u32,
    backend: BackendKind,
    tier: Tier,
) -> IpcResponse {
    match cmd {
        IpcCommand::Status => IpcResponse {
            ok: true,
            status: "running".to_string(),
            pid: Some(pid),
            backend: Some(backend),
            tier: Some(tier),
            message: Some("gemini-rs CEF active".to_string()),
        },
        IpcCommand::Show => IpcResponse {
            ok: true,
            status: "shown".to_string(),
            pid: Some(pid),
            backend: Some(backend),
            tier: Some(tier),
            message: Some("show requested".to_string()),
        },
        IpcCommand::Hide => IpcResponse {
            ok: true,
            status: "hidden".to_string(),
            pid: Some(pid),
            backend: Some(backend),
            tier: Some(tier),
            message: Some("hidden to tray".to_string()),
        },
        IpcCommand::Quit => IpcResponse {
            ok: true,
            status: "quitting".to_string(),
            pid: Some(pid),
            backend: Some(backend),
            tier: Some(tier),
            message: Some("shutting down".to_string()),
        },
    }
}

async fn terminate_child(child: &mut tokio::process::Child) {
    let _ = child.start_kill();
    let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
}

fn print_probe_text(report: &ProbeReport) {
    println!("tier={} score={}", report.tier, report.score);
    println!(
        "hw: ram_total_mib={} threads={} simd_ok={} vram_mib={:?} igpu={} mem_psi_avg10={:.2} gpu={} session={}",
        report.hw.ram_total_mib,
        report.hw.threads,
        report.hw.simd_ok,
        report.hw.vram_mib,
        report.hw.igpu,
        report.hw.mem_psi_avg10,
        report.hw.gpu_vendor,
        report.hw.session,
    );
    println!("cef_available={}", report.cef_available);
    println!("browsers ({}):", report.browsers.len());
    for browser in &report.browsers {
        println!("  - {}", browser.display());
    }
    println!(
        "capabilities: close_to_tray={} isolated_flags_effective={} cdp_supported={} tray={} global_shortcut={}",
        report.capabilities.close_to_tray,
        report.capabilities.isolated_flags_effective,
        report.capabilities.cdp_supported,
        report.capabilities.tray,
        report.capabilities.global_shortcut
    );
    for w in &report.warnings {
        println!("warning: {w}");
    }
}

fn print_dry_run_text(report: &DryRunReport) {
    println!(
        "backend={} profile={} tier={} score={}",
        report.backend, report.profile_mode, report.tier, report.score
    );
    println!("executable: {}", report.executable.display());
    println!("args: {}", report.args.join(" "));
    if let Some(dir) = &report.profile_dir {
        println!("profile_dir: {}", dir.display());
    }
    println!(
        "capabilities: close_to_tray={} isolated_flags_effective={} cdp_supported={} tray={} global_shortcut={}",
        report.capabilities.close_to_tray,
        report.capabilities.isolated_flags_effective,
        report.capabilities.cdp_supported,
        report.capabilities.tray,
        report.capabilities.global_shortcut
    );
    for w in &report.warnings {
        println!("warning: {w}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_parses_probe_json() {
        let cli = Cli::try_parse_from(["gemini-rs", "--probe", "--json"]).expect("parse --probe");
        assert!(cli.probe);
        assert!(cli.json);
        assert!(!cli.dry_run);
    }

    #[test]
    fn cli_parses_dry_run_matrix_flags() {
        let cli = Cli::try_parse_from([
            "gemini-rs",
            "--dry-run",
            "--json",
            "--backend",
            "chromium",
            "--profile",
            "dedicated",
            "--tier",
            "poor",
            "--browser",
            "/usr/bin/chromium",
            "--profile-dir",
            "/tmp/gem-prof",
            "--shortcut",
            "Super+G",
            "--cdp-pipe",
            "--v8-max-old-space-mb",
            "512",
            "--no-tray",
            "--no-hotkey",
        ])
        .expect("parse --dry-run flags");

        let ov = cli.to_overrides();
        assert_eq!(ov.backend, Some(BackendKind::Chromium));
        assert_eq!(ov.profile, Some(ProfileMode::Dedicated));
        assert_eq!(ov.tier, Some(Some(Tier::Poor)));
        assert_eq!(ov.browser, Some(PathBuf::from("/usr/bin/chromium")));
        assert_eq!(ov.profile_dir, Some(PathBuf::from("/tmp/gem-prof")));
        assert_eq!(ov.shortcut.as_deref(), Some("Super+G"));
        assert_eq!(ov.cdp_pipe, Some(true));
        assert_eq!(ov.v8_max_old_space_mb, Some(512));
        assert_eq!(ov.no_tray, Some(true));
        assert_eq!(ov.no_hotkey, Some(true));
    }

    #[test]
    fn cli_omitted_bool_flags_do_not_clobber_config() {
        let cli = Cli::try_parse_from(["gemini-rs"]).expect("parse bare command");
        let ov = cli.to_overrides();
        assert_eq!(ov.cdp_pipe, None);
        assert_eq!(ov.no_tray, None);
        assert_eq!(ov.no_hotkey, None);
        assert_eq!(ov.tier, None);
    }

    #[test]
    fn cli_parses_autostart_and_ctl_subcommands() {
        let auto = Cli::try_parse_from(["gemini-rs", "--autostart", "enable"])
            .expect("parse --autostart");
        assert!(matches!(auto.autostart, Some(AutostartArg::Enable)));

        let ctl = Cli::try_parse_from(["gemini-rs", "--ctl", "quit"]).expect("parse --ctl");
        assert!(matches!(ctl.ctl, Some(CtlArg::Quit)));
    }

    #[test]
    fn resolve_backend_kind_handles_cef_unavailable_and_auto_fallback() {
        let browsers = vec![PathBuf::from("/usr/bin/chromium")];
        assert_eq!(
            resolve_backend_kind(BackendKind::Auto, false, &browsers).expect("auto falls back"),
            BackendKind::Chromium
        );
        assert_eq!(
            resolve_backend_kind(BackendKind::Auto, true, &[]).expect("auto uses cef"),
            BackendKind::Cef
        );
        let err = resolve_backend_kind(BackendKind::Auto, false, &[])
            .expect_err("auto with neither browser nor cef must fail");
        assert!(matches!(err, GeminiError::BrowserNotFound(_)));

        #[cfg(not(feature = "cef"))]
        {
            let cef_err = resolve_backend_kind(BackendKind::Cef, false, &browsers)
                .expect_err("explicit cef without feature must fail");
            assert!(matches!(cef_err, GeminiError::BackendUnavailable(_)));
        }
    }

    #[test]
    fn dry_run_plan_rejects_shared_with_cdp_pipe_and_handles_cef_backend() {
        let hw = HwInfo::default();
        let bad_cfg = AppConfig {
            backend: BackendKind::Chromium,
            profile: ProfileMode::Shared,
            cdp_pipe: true,
            ..Default::default()
        };
        assert!(matches!(
            bad_cfg.validate(),
            Err(GeminiError::InvalidConfig(_))
        ));

        #[cfg(not(feature = "cef"))]
        {
            let cef_cfg = AppConfig {
                backend: BackendKind::Cef,
                ..Default::default()
            };
            let err = build_launch_plan(&cef_cfg, &hw)
                .expect_err("--backend cef without cef feature must return BackendUnavailable");
            assert!(matches!(err, GeminiError::BackendUnavailable(_)));
        }
    }

    #[test]
    fn ipc_responses_reflect_backend_capabilities() {
        let chrom_hide =
            build_chromium_ipc_response(IpcCommand::Hide, 100, BackendKind::Chromium, Tier::Normal);
        assert!(!chrom_hide.ok);
        assert_eq!(chrom_hide.status, "unsupported");

        let cef_hide = build_cef_ipc_response(IpcCommand::Hide, 101, BackendKind::Cef, Tier::High);
        assert!(cef_hide.ok);
        assert_eq!(cef_hide.status, "hidden");
    }

    #[test]
    fn error_exit_codes_distinguish_invalid_config_from_runtime() {
        assert_eq!(GeminiError::InvalidConfig("bad".into()).exit_code(), 2);
        assert_eq!(GeminiError::BrowserNotFound("none".into()).exit_code(), 1);
        assert_eq!(GeminiError::BackendUnavailable("no cef".into()).exit_code(), 1);
        assert_eq!(GeminiError::IpcError("down".into()).exit_code(), 1);
    }
}
