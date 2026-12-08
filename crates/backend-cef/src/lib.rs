#![cfg_attr(not(feature = "cef"), forbid(unsafe_code))]

//! Optional Chromium Embedded Framework (CEF) backend gated behind `--features cef`.

#[cfg(feature = "cef")]
mod runtime;

use config::{AppConfig, default_cef_profile_dir};
use core_types::{
    Backend, BackendKind, CapabilityReport, GeminiError, GraphicsSession, HwInfo, IpcCommand,
    LaunchPlan, ProfileMode, Result, Tier,
};
use std::path::{Path, PathBuf};
use tokio::sync::mpsc::Receiver;

/// Realistic Chromium User-Agent string compatible with Google OAuth flows.
pub const REALISTIC_CHROMIUM_UA: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/136.0.0.0 Safari/537.36";

/// Security-forbidden Chromium switches that must never be emitted.
pub const FORBIDDEN_FLAGS: &[&str] = &[
    "--no-sandbox",
    "--enable-unsafe-webgpu",
    "--remote-debugging-port",
];

/// Pinned CEF crate/SDK version string used by `download-cef`.
pub const CEF_CRATE_VERSION: &str = "158.1.0+158.0.7";

/// CEF execution backend (requires `--features cef` and a CEF runtime directory).
#[derive(Debug, Default, Clone, Copy)]
pub struct CefBackend;

impl CefBackend {
    /// Returns `true` when compiled with `--features cef`.
    pub const fn is_compiled() -> bool {
        is_compiled_with_cef()
    }

    /// Returns structured unavailability error when `--features cef` is not enabled.
    pub fn unavailable_error() -> GeminiError {
        GeminiError::BackendUnavailable(
            "CEF backend is not enabled in this build; rebuild with `cargo build --features cef` and set CEF_PATH (or run `gemini-rs-fetch-cef`)"
                .to_string(),
        )
    }

    /// Validates CEF availability for launching.
    pub fn ensure_available() -> Result<()> {
        if !is_compiled_with_cef() {
            return Err(Self::unavailable_error());
        }
        if find_cef_path().is_none() {
            return Err(GeminiError::BackendUnavailable(
                "CEF runtime directory not found; set CEF_PATH to a directory containing libcef.so or extract CEF to ~/.cache/gemini-rs-cef"
                    .to_string(),
            ));
        }
        Ok(())
    }
}

impl Backend for CefBackend {
    fn kind(&self) -> BackendKind {
        BackendKind::Cef
    }

    fn capabilities(&self, _profile_mode: ProfileMode) -> CapabilityReport {
        CapabilityReport {
            close_to_tray: true,
            isolated_flags_effective: true,
            cdp_supported: false,
            global_shortcut: false,
            tray: false,
        }
    }
}

/// Returns `true` when compiled with `--features cef`.
pub const fn is_compiled_with_cef() -> bool {
    cfg!(feature = "cef")
}

/// Searches for a valid CEF runtime directory containing `libcef.so`.
///
/// Checks `CEF_PATH` first, then `$HOME/.cache/gemini-rs-cef`.
pub fn find_cef_path() -> Option<PathBuf> {
    let cef_path_env = std::env::var("CEF_PATH").ok();
    let home_dir = std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    find_cef_path_from(cef_path_env.as_deref(), home_dir.as_deref())
}

fn find_cef_path_from(cef_path_env: Option<&str>, home_dir: Option<&Path>) -> Option<PathBuf> {
    if let Some(raw) = cef_path_env.map(str::trim).filter(|s| !s.is_empty()) {
        let candidate = PathBuf::from(raw);
        if is_valid_cef_dir(&candidate) {
            return Some(candidate);
        }
    }

    if let Some(home) = home_dir {
        let cache_dir = home.join(".cache").join("gemini-rs-cef");
        if is_valid_cef_dir(&cache_dir) {
            return Some(cache_dir);
        }
    }

    None
}

fn is_valid_cef_dir(dir: &Path) -> bool {
    dir.is_dir() && dir.join("libcef.so").is_file()
}

/// Returns `true` if `backend-cef` was compiled with `--features cef` and a valid CEF
/// runtime directory (`libcef.so`) was found.
pub fn is_cef_available() -> bool {
    is_compiled_with_cef() && find_cef_path().is_some()
}

/// Builds safe Chromium command-line switches for the CEF backend based on hardware [`Tier`].
pub fn build_cef_switches(cfg: &AppConfig, hw: &HwInfo, tier: Tier) -> Result<Vec<String>> {
    let mut switches = Vec::new();

    match hw.session {
        GraphicsSession::Wayland => switches.push("--ozone-platform=wayland".to_string()),
        GraphicsSession::X11 => switches.push("--ozone-platform=x11".to_string()),
        GraphicsSession::Headless | GraphicsSession::Unknown => {}
    }

    match tier {
        Tier::Poor => {
            switches.push("--enable-low-end-device-mode".to_string());
            switches.push("--process-per-site".to_string());
            switches.push("--renderer-process-limit=2".to_string());
            switches.push("--num-raster-threads=1".to_string());
            switches.push("--force-gpu-mem-available-mb=256".to_string());
            switches.push("--disable-background-networking".to_string());
            switches.push("--disk-cache-size=134217728".to_string());
            switches.push("--disable-smooth-scrolling".to_string());
            if hw.vram_mib.is_some_and(|vram| vram < 1024) {
                switches.push("--disable-gpu-rasterization".to_string());
            }
            if let Some(mb) = cfg.v8_max_old_space_mb {
                switches.push(format!("--js-flags=--max-old-space-size={mb}"));
            }
        }
        Tier::Normal => {
            switches.push("--num-raster-threads=2".to_string());
            switches.push("--disable-background-networking".to_string());
            switches.push("--disk-cache-size=268435456".to_string());
        }
        Tier::High => {}
    }

    ensure_no_forbidden_flags(&switches)?;
    Ok(switches)
}

/// Builds an isolated CEF [`LaunchPlan`] for a given CEF runtime directory.
pub fn build_cef_launch_plan(
    cef_dir: PathBuf,
    cfg: &AppConfig,
    hw: &HwInfo,
    tier: Tier,
    score: u8,
) -> Result<LaunchPlan> {
    cfg.validate()?;

    let switches = build_cef_switches(cfg, hw, tier)?;
    let profile_dir = cfg
        .profile_dir
        .clone()
        .unwrap_or_else(default_cef_profile_dir);

    let mut warnings = Vec::new();
    if cfg.profile == ProfileMode::Shared {
        warnings.push(
            "CEF backend always uses an isolated profile directory (cef-profile) and ignores --profile shared"
                .to_string(),
        );
    }
    if cfg.cdp_pipe {
        warnings.push(
            "CEF backend does not support --cdp-pipe; ignoring CDP pipe option".to_string(),
        );
    }
    if cfg.v8_max_old_space_mb.is_some() && tier != Tier::Poor {
        warnings.push(format!(
            "--v8-max-old-space-mb is only applied on the 'poor' tier (current tier: {tier})"
        ));
    }

    Ok(LaunchPlan {
        backend: BackendKind::Cef,
        executable: cef_dir,
        args: switches,
        profile_mode: ProfileMode::Dedicated,
        profile_dir: Some(profile_dir),
        tier,
        score,
        capabilities: CefBackend.capabilities(ProfileMode::Dedicated),
        warnings,
    })
}

/// Resolves CEF runtime availability and produces a [`LaunchPlan`].
///
/// When compiled without `--features cef`, returns [`GeminiError::BackendUnavailable`]
/// with build and `CEF_PATH` setup instructions.
pub fn plan_launch(cfg: &AppConfig, hw: &HwInfo, tier: Tier, score: u8) -> Result<LaunchPlan> {
    cfg.validate()?;

    if !is_compiled_with_cef() {
        return Err(CefBackend::unavailable_error());
    }

    let cef_dir = find_cef_path().ok_or_else(|| {
        GeminiError::BackendUnavailable(
            "CEF runtime directory not found; set CEF_PATH to a directory containing libcef.so or extract CEF to ~/.cache/gemini-rs-cef"
                .to_string(),
        )
    })?;

    build_cef_launch_plan(cef_dir, cfg, hw, tier, score)
}

/// Runs the CEF application loop, handling `Show`, `Hide`, `Status`, and `Quit` IPC commands.
///
/// When compiled without `--features cef`, returns [`GeminiError::BackendUnavailable`].
pub fn run_cef_app(plan: &LaunchPlan, rx: Receiver<IpcCommand>) -> Result<()> {
    #[cfg(not(feature = "cef"))]
    {
        let _ = (plan, rx);
        Err(CefBackend::unavailable_error())
    }

    #[cfg(feature = "cef")]
    {
        runtime::run(plan, rx)
    }
}

/// Verifies that no forbidden security/privacy flag is present in `args`.
pub fn ensure_no_forbidden_flags(args: &[String]) -> Result<()> {
    for arg in args {
        for &forbidden in FORBIDDEN_FLAGS {
            if arg == forbidden || arg.starts_with(&format!("{forbidden}=")) {
                return Err(GeminiError::InvalidConfig(format!(
                    "security invariant violated: forbidden flag '{arg}' emitted"
                )));
            }
        }
    }
    Ok(())
}

/// Downloads and extracts the pinned CEF runtime archive into `dest_dir`.
#[cfg(feature = "cef-download")]
pub fn download_cef_runtime(dest_dir: &Path, show_progress: bool) -> Result<PathBuf> {
    std::fs::create_dir_all(dest_dir)?;
    let url = download_cef::default_download_url();
    let version = download_cef::default_version(CEF_CRATE_VERSION);
    let archive = download_cef::download_target_archive_from(
        &url,
        download_cef::DEFAULT_TARGET,
        &version,
        dest_dir,
        show_progress,
    )
    .map_err(|err| GeminiError::BackendUnavailable(format!("failed to download CEF: {err}")))?;

    let extracted = download_cef::extract_target_archive(
        download_cef::DEFAULT_TARGET,
        &archive,
        dest_dir,
        show_progress,
    )
    .map_err(|err| GeminiError::BackendUnavailable(format!("failed to extract CEF: {err}")))?;

    Ok(extracted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(prefix: &str) -> Self {
            let uniq = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("clock")
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "gemini-rs-cef-{prefix}-{}-{uniq}",
                std::process::id()
            ));
            fs::create_dir_all(&path).expect("create temp dir");
            Self { path }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn capability_report_matches_contract() {
        let backend = CefBackend;
        assert_eq!(backend.kind(), BackendKind::Cef);

        for mode in [ProfileMode::Shared, ProfileMode::Dedicated] {
            assert_eq!(
                backend.capabilities(mode),
                CapabilityReport {
                    close_to_tray: true,
                    isolated_flags_effective: true,
                    cdp_supported: false,
                    global_shortcut: false,
                    tray: false,
                }
            );
        }
    }

    #[cfg(not(feature = "cef"))]
    #[test]
    fn non_cef_build_returns_clear_unavailable_errors() {
        assert!(!is_compiled_with_cef());
        assert!(!CefBackend::is_compiled());
        assert!(!is_cef_available());

        let cfg = AppConfig::default();
        let hw = HwInfo::default();
        let err = plan_launch(&cfg, &hw, Tier::Normal, 50)
            .expect_err("plan_launch without cef feature must return BackendUnavailable");
        match err {
            GeminiError::BackendUnavailable(msg) => {
                assert!(msg.contains("--features cef"));
                assert!(msg.contains("CEF_PATH"));
            }
            other => panic!("unexpected error: {other:?}"),
        }

        let plan = build_cef_launch_plan(PathBuf::from("/tmp/cef"), &cfg, &hw, Tier::Normal, 50)
            .expect("pure plan builder");
        let (_tx, rx) = tokio::sync::mpsc::channel(4);
        let run_err = run_cef_app(&plan, rx)
            .expect_err("run_cef_app without cef feature must return BackendUnavailable");
        assert!(matches!(run_err, GeminiError::BackendUnavailable(_)));
    }

    #[test]
    fn cef_path_discovery_checks_env_then_cache_and_libcef_so() {
        let tmp = TempDir::new("path");
        let env_dir = tmp.path.join("env-cef");
        let home_dir = tmp.path.join("home");
        let cache_dir = home_dir.join(".cache/gemini-rs-cef");

        fs::create_dir_all(&env_dir).expect("mkdir env_dir");
        fs::create_dir_all(&cache_dir).expect("mkdir cache_dir");

        // Neither has libcef.so yet
        assert_eq!(
            find_cef_path_from(Some(&env_dir.to_string_lossy()), Some(&home_dir)),
            None
        );

        // Cache has libcef.so -> fallback works
        fs::write(cache_dir.join("libcef.so"), b"stub").expect("write cache libcef.so");
        assert_eq!(
            find_cef_path_from(Some(&env_dir.to_string_lossy()), Some(&home_dir)),
            Some(cache_dir.clone())
        );

        // Env has libcef.so -> env takes precedence over cache
        fs::write(env_dir.join("libcef.so"), b"stub").expect("write env libcef.so");
        assert_eq!(
            find_cef_path_from(Some(&env_dir.to_string_lossy()), Some(&home_dir)),
            Some(env_dir.clone())
        );
    }

    #[test]
    fn switch_generation_covers_tiers_and_forbids_banned_flags() {
        let tmp = TempDir::new("switches");
        let cef_dir = tmp.path.join("cef");
        let profile_dir = tmp.path.join("cef-profile");
        let hw_poor = HwInfo {
            ram_total_mib: 4096,
            threads: 4,
            simd_ok: false,
            vram_mib: Some(512),
            igpu: false,
            mem_psi_avg10: 0.0,
            session: GraphicsSession::Wayland,
            ..Default::default()
        };
        let cfg = AppConfig {
            profile: ProfileMode::Dedicated,
            profile_dir: Some(profile_dir.clone()),
            v8_max_old_space_mb: Some(512),
            ..Default::default()
        };

        let plan_poor = build_cef_launch_plan(cef_dir.clone(), &cfg, &hw_poor, Tier::Poor, 15)
            .expect("poor cef plan");
        assert_eq!(plan_poor.backend, BackendKind::Cef);
        assert_eq!(plan_poor.profile_dir, Some(profile_dir));
        assert!(plan_poor.capabilities.close_to_tray);
        assert!(plan_poor.args.contains(&"--ozone-platform=wayland".to_string()));
        assert!(plan_poor.args.contains(&"--enable-low-end-device-mode".to_string()));
        assert!(plan_poor.args.contains(&"--disable-gpu-rasterization".to_string()));
        assert!(plan_poor.args.contains(&"--js-flags=--max-old-space-size=512".to_string()));
        ensure_no_forbidden_flags(&plan_poor.args).expect("no forbidden flags");

        let plan_normal = build_cef_launch_plan(cef_dir.clone(), &cfg, &hw_poor, Tier::Normal, 50)
            .expect("normal cef plan");
        assert!(plan_normal.args.contains(&"--num-raster-threads=2".to_string()));
        assert!(plan_normal.args.contains(&"--disk-cache-size=268435456".to_string()));
        ensure_no_forbidden_flags(&plan_normal.args).expect("no forbidden flags");

        let hw_high = HwInfo {
            session: GraphicsSession::Headless,
            ..Default::default()
        };
        let plan_high = build_cef_launch_plan(cef_dir, &cfg, &hw_high, Tier::High, 100)
            .expect("high cef plan");
        assert!(plan_high.args.is_empty());
        ensure_no_forbidden_flags(&plan_high.args).expect("no forbidden flags");
    }

    #[test]
    fn forbidden_flags_rejected_in_cef() {
        for bad in [
            "--no-sandbox",
            "--enable-unsafe-webgpu",
            "--remote-debugging-port",
            "--remote-debugging-port=9222",
        ] {
            let err = ensure_no_forbidden_flags(&[bad.to_string()])
                .expect_err("forbidden flag must fail");
            assert!(matches!(err, GeminiError::InvalidConfig(_)));
        }
    }
}
