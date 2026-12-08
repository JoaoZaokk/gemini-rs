#![forbid(unsafe_code)]

//! Chromium `--app=` backend discovery, honest profile contract, and launch planning.

use config::AppConfig;
use core_types::{
    Backend, BackendKind, CapabilityReport, GeminiError, HwInfo, LaunchPlan, ProfileMode, Result,
    Tier,
};
use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
pub use tier::{FORBIDDEN_FLAGS, ensure_no_forbidden_flags};
use tokio::process::{Child, Command};

/// Chromium-family executable names searched in descending priority order.
pub const BROWSER_CANDIDATES: &[&str] = &[
    "google-chrome-stable",
    "google-chrome",
    "chromium",
    "chromium-browser",
    "microsoft-edge-stable",
    "microsoft-edge",
    "brave-browser",
];

/// Chromium `--app=` execution backend.
#[derive(Debug, Default, Clone, Copy)]
pub struct ChromiumBackend;

impl Backend for ChromiumBackend {
    fn kind(&self) -> BackendKind {
        BackendKind::Chromium
    }

    fn capabilities(&self, profile_mode: ProfileMode) -> CapabilityReport {
        match profile_mode {
            ProfileMode::Shared => CapabilityReport {
                close_to_tray: false,
                isolated_flags_effective: false,
                cdp_supported: false,
                global_shortcut: false,
                tray: false,
            },
            ProfileMode::Dedicated => CapabilityReport {
                close_to_tray: false,
                isolated_flags_effective: true,
                cdp_supported: true,
                global_shortcut: false,
                tray: false,
            },
        }
    }
}

/// Discovers available Chromium-based browsers in priority order.
///
/// Checks `override_bin` (or `GEMINI_BROWSER_BIN` when `override_bin` is `None`) first,
/// then searches `BROWSER_CANDIDATES` via `PATH` (`which`) and well-known fixed paths
/// (`/opt/...`, `/usr/bin/*`, `$HOME/.local/bin/*`), deduplicated by canonical path.
pub fn discover_browsers(override_bin: Option<&Path>) -> Vec<PathBuf> {
    let env_override = if override_bin.is_none() {
        std::env::var_os("GEMINI_BROWSER_BIN")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    } else {
        None
    };
    let effective_override = override_bin.or(env_override.as_deref());
    let path_env = std::env::var_os("PATH");
    let home_dir = std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    discover_browsers_with(
        effective_override,
        path_env.as_deref(),
        home_dir.as_deref(),
        &[Path::new("/usr/bin")],
        true,
    )
}

/// Resolves the highest-priority browser executable or returns [`GeminiError::BrowserNotFound`].
///
/// When `override_bin` (or `GEMINI_BROWSER_BIN`) is specified explicitly, failing to find or
/// execute that override returns an error instead of silently falling back to another browser.
pub fn resolve_browser(override_bin: Option<&Path>) -> Result<PathBuf> {
    let env_override = if override_bin.is_none() {
        std::env::var_os("GEMINI_BROWSER_BIN")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    } else {
        None
    };
    let effective_override = override_bin.or(env_override.as_deref());
    let path_env = std::env::var_os("PATH");
    let home_dir = std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);

    resolve_browser_with(
        effective_override,
        path_env.as_deref(),
        home_dir.as_deref(),
        &[Path::new("/usr/bin")],
        true,
    )
}

fn resolve_browser_with(
    override_bin: Option<&Path>,
    path_env: Option<&OsStr>,
    home_dir: Option<&Path>,
    system_dirs: &[&Path],
    include_opt_paths: bool,
) -> Result<PathBuf> {
    if let Some(over) = override_bin {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        collect_override_matches(over, path_env, &mut seen, &mut out);
        return out.into_iter().next().ok_or_else(|| {
            GeminiError::BrowserNotFound(format!(
                "configured browser '{}' does not exist or is not executable",
                over.display()
            ))
        });
    }

    discover_browsers_with(None, path_env, home_dir, system_dirs, include_opt_paths)
        .into_iter()
        .next()
        .ok_or_else(|| {
            GeminiError::BrowserNotFound(format!(
                "no Chromium-based browser found (searched: {})",
                BROWSER_CANDIDATES.join(", ")
            ))
        })
}

fn discover_browsers_with(
    override_bin: Option<&Path>,
    path_env: Option<&OsStr>,
    home_dir: Option<&Path>,
    system_dirs: &[&Path],
    include_opt_paths: bool,
) -> Vec<PathBuf> {
    let mut results = Vec::new();
    let mut seen_canonical = HashSet::new();

    if let Some(over) = override_bin {
        collect_override_matches(over, path_env, &mut seen_canonical, &mut results);
    }

    for &candidate in BROWSER_CANDIDATES {
        if let Some(paths) = path_env
            && let Ok(matches) = which::which_in_all(candidate, Some(paths), Path::new("."))
        {
            for path in matches {
                push_if_executable(&path, &mut seen_canonical, &mut results);
            }
        }

        if include_opt_paths {
            for &opt_path in vendor_opt_paths(candidate) {
                push_if_executable(Path::new(opt_path), &mut seen_canonical, &mut results);
            }
        }

        for dir in system_dirs {
            push_if_executable(&dir.join(candidate), &mut seen_canonical, &mut results);
        }

        if let Some(home) = home_dir {
            push_if_executable(
                &home.join(".local/bin").join(candidate),
                &mut seen_canonical,
                &mut results,
            );
        }
    }

    results
}

fn collect_override_matches(
    override_bin: &Path,
    path_env: Option<&OsStr>,
    seen_canonical: &mut HashSet<PathBuf>,
    results: &mut Vec<PathBuf>,
) {
    if override_bin.as_os_str().is_empty() {
        return;
    }

    push_if_executable(override_bin, seen_canonical, results);

    let is_bare_name = override_bin
        .parent()
        .is_none_or(|parent| parent.as_os_str().is_empty());
    if is_bare_name
        && let Some(paths) = path_env
        && let Ok(matches) = which::which_in_all(override_bin, Some(paths), Path::new("."))
    {
        for path in matches {
            push_if_executable(&path, seen_canonical, results);
        }
    }
}

fn vendor_opt_paths(candidate: &str) -> &'static [&'static str] {
    match candidate {
        "google-chrome-stable" | "google-chrome" => &["/opt/google/chrome/chrome"],
        "microsoft-edge-stable" | "microsoft-edge" => &["/opt/microsoft/msedge/msedge"],
        "brave-browser" => &["/opt/brave.com/brave/brave"],
        _ => &[],
    }
}

fn push_if_executable(
    path: &Path,
    seen_canonical: &mut HashSet<PathBuf>,
    results: &mut Vec<PathBuf>,
) {
    if !is_executable_file(path) {
        return;
    }
    let key = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if seen_canonical.insert(key) {
        results.push(path.to_path_buf());
    }
}

fn is_executable_file(path: &Path) -> bool {
    match fs::metadata(path) {
        Ok(meta) => meta.is_file() && (meta.permissions().mode() & 0o111) != 0,
        Err(_) => false,
    }
}

/// Builds a validated [`LaunchPlan`] for the Chromium `--app=` backend.
pub fn plan_launch(cfg: &AppConfig, hw: &HwInfo, tier: Tier, score: u8) -> Result<LaunchPlan> {
    cfg.validate()?;
    let executable = resolve_browser(cfg.browser.as_deref())?;
    plan_launch_with_executable(executable, cfg, hw, tier, score)
}

/// Builds a validated [`LaunchPlan`] using an already-resolved browser executable path.
pub fn plan_launch_with_executable(
    executable: PathBuf,
    cfg: &AppConfig,
    hw: &HwInfo,
    tier: Tier,
    score: u8,
) -> Result<LaunchPlan> {
    cfg.validate()?;

    let backend = ChromiumBackend;
    let capabilities = backend.capabilities(cfg.profile);
    let profile_dir = match cfg.profile {
        ProfileMode::Shared => None,
        ProfileMode::Dedicated => Some(cfg.effective_profile_dir()),
    };

    let tier_flags = tier::build_browser_flags(
        tier,
        hw,
        cfg.profile,
        profile_dir.as_deref(),
        cfg.cdp_pipe,
        cfg.v8_max_old_space_mb,
    )?;

    let mut warnings = tier_flags.warnings;
    match cfg.profile {
        ProfileMode::Shared => {
            if tier != Tier::High || cfg.v8_max_old_space_mb.is_some() {
                warnings.push(
                    "tier memory and raster tuning flags are omitted in shared profile mode; use --profile dedicated for isolated flags"
                        .to_string(),
                );
            }
        }
        ProfileMode::Dedicated => {
            if cfg.v8_max_old_space_mb.is_some() && tier != Tier::Poor {
                warnings.push(format!(
                    "--v8-max-old-space-mb is only applied on the 'poor' tier (current tier: {tier})"
                ));
            }
        }
    }

    ensure_no_forbidden_flags(&tier_flags.args)?;

    Ok(LaunchPlan {
        backend: BackendKind::Chromium,
        executable,
        args: tier_flags.args,
        profile_mode: cfg.profile,
        profile_dir,
        tier,
        score,
        capabilities,
        warnings,
    })
}

/// Spawns a Chromium child process from a resolved [`LaunchPlan`] with `kill_on_drop(true)`.
pub fn spawn_plan(plan: &LaunchPlan) -> Result<Child> {
    if plan.backend != BackendKind::Chromium {
        return Err(GeminiError::InvalidConfig(format!(
            "cannot spawn '{}' plan with Chromium backend",
            plan.backend
        )));
    }
    ensure_no_forbidden_flags(&plan.args)?;

    if let Some(ref dir) = plan.profile_dir {
        fs::create_dir_all(dir)?;
    }

    let child = Command::new(&plan.executable)
        .args(&plan.args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;

    Ok(child)
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_types::{GEMINI_APP_URL, GEMINI_WM_CLASS, GraphicsSession};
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
                "gemini-rs-{prefix}-{}-{uniq}",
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

    fn make_executable(path: &Path, body: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent dirs");
        }
        fs::write(path, body).expect("write script");
        let mut perms = fs::metadata(path).expect("metadata").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(path, perms).expect("chmod 755");
    }

    fn make_non_executable(path: &Path) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent dirs");
        }
        fs::write(path, "#!/bin/sh\nexit 0\n").expect("write file");
        let mut perms = fs::metadata(path).expect("metadata").permissions();
        perms.set_mode(0o644);
        fs::set_permissions(path, perms).expect("chmod 644");
    }

    fn sample_hw(session: GraphicsSession, vram_mib: Option<u64>) -> HwInfo {
        HwInfo {
            ram_total_mib: 8192,
            threads: 4,
            simd_ok: true,
            vram_mib,
            igpu: vram_mib.is_none(),
            mem_psi_avg10: 0.0,
            session,
            ..Default::default()
        }
    }

    #[test]
    fn capability_reports_are_honest() {
        let backend = ChromiumBackend;
        assert_eq!(backend.kind(), BackendKind::Chromium);

        let shared = backend.capabilities(ProfileMode::Shared);
        assert_eq!(
            shared,
            CapabilityReport {
                close_to_tray: false,
                isolated_flags_effective: false,
                cdp_supported: false,
                global_shortcut: false,
                tray: false,
            }
        );

        let dedicated = backend.capabilities(ProfileMode::Dedicated);
        assert_eq!(
            dedicated,
            CapabilityReport {
                close_to_tray: false,
                isolated_flags_effective: true,
                cdp_supported: true,
                global_shortcut: false,
                tray: false,
            }
        );
    }

    #[test]
    fn browser_discovery_priority_permissions_and_dedup() {
        let tmp = TempDir::new("discover");
        let bin_dir = tmp.path.join("path-bin");
        let sys_dir = tmp.path.join("usr-bin");
        let home_dir = tmp.path.join("home");
        let local_bin = home_dir.join(".local/bin");

        let chrome_non_exec = bin_dir.join("google-chrome-stable");
        make_non_executable(&chrome_non_exec);

        let chromium_path = bin_dir.join("chromium");
        make_executable(&chromium_path, "#!/bin/sh\nexit 0\n");

        let brave_local = local_bin.join("brave-browser");
        make_executable(&brave_local, "#!/bin/sh\nexit 0\n");

        let chrome_sys = sys_dir.join("google-chrome");
        make_executable(&chrome_sys, "#!/bin/sh\nexit 0\n");

        // Symlink duplicate inside local_bin pointing to chromium_path
        let chromium_dup = local_bin.join("chromium");
        std::os::unix::fs::symlink(&chromium_path, &chromium_dup).expect("symlink");

        let override_script = tmp.path.join("custom-browser");
        make_executable(&override_script, "#!/bin/sh\nexit 0\n");

        let found = discover_browsers_with(
            Some(&override_script),
            Some(bin_dir.as_os_str()),
            Some(&home_dir),
            &[&sys_dir],
            false,
        );

        assert_eq!(
            found,
            vec![
                override_script.clone(),
                chrome_sys.clone(),
                chromium_path.clone(),
                brave_local.clone(),
            ]
        );

        // Without override, google-chrome (2nd priority) comes before chromium (3rd) and brave (7th)
        let without_override = discover_browsers_with(
            None,
            Some(bin_dir.as_os_str()),
            Some(&home_dir),
            &[&sys_dir],
            false,
        );
        assert_eq!(
            without_override,
            vec![chrome_sys, chromium_path, brave_local]
        );

        // Missing explicit override fails resolve_browser_with instead of falling back
        let missing = tmp.path.join("does-not-exist");
        let err = resolve_browser_with(
            Some(&missing),
            Some(bin_dir.as_os_str()),
            Some(&home_dir),
            &[&sys_dir],
            false,
        )
        .expect_err("missing explicit override must fail");
        assert!(matches!(err, GeminiError::BrowserNotFound(_)));
    }

    #[test]
    fn shared_mode_rejects_cdp_pipe_and_omits_tier_flags() {
        let tmp = TempDir::new("shared-plan");
        let browser = tmp.path.join("mock-chrome");
        make_executable(&browser, "#!/bin/sh\nexit 0\n");

        let hw = sample_hw(GraphicsSession::Wayland, Some(512));

        let invalid_cfg = AppConfig {
            profile: ProfileMode::Shared,
            cdp_pipe: true,
            browser: Some(browser.clone()),
            ..Default::default()
        };
        let err = plan_launch(&invalid_cfg, &hw, Tier::Poor, 15)
            .expect_err("shared + cdp_pipe must fail");
        assert!(matches!(err, GeminiError::InvalidConfig(_)));

        for tier in [Tier::Poor, Tier::Normal, Tier::High] {
            let cfg = AppConfig {
                profile: ProfileMode::Shared,
                cdp_pipe: false,
                browser: Some(browser.clone()),
                v8_max_old_space_mb: Some(512),
                ..Default::default()
            };
            let plan = plan_launch(&cfg, &hw, tier, 20).expect("shared plan");
            assert_eq!(plan.backend, BackendKind::Chromium);
            assert_eq!(plan.profile_mode, ProfileMode::Shared);
            assert_eq!(plan.profile_dir, None);
            assert_eq!(
                plan.args,
                vec![
                    format!("--app={GEMINI_APP_URL}"),
                    format!("--class={GEMINI_WM_CLASS}"),
                    "--ozone-platform=wayland".to_string(),
                ]
            );
            assert!(!plan.capabilities.isolated_flags_effective);
            assert!(!plan.capabilities.cdp_supported);
            assert!(!plan.capabilities.close_to_tray);
            assert!(!plan.warnings.is_empty());
            ensure_no_forbidden_flags(&plan.args).expect("no forbidden flags");
        }
    }

    #[test]
    fn dedicated_mode_matrix_across_tiers_vram_and_cdp() {
        let tmp = TempDir::new("dedicated-plan");
        let browser = tmp.path.join("mock-chrome");
        make_executable(&browser, "#!/bin/sh\nexit 0\n");
        let profile_dir = tmp.path.join("prof");

        // 1. Poor + low VRAM (<1024 MiB) + explicit v8_max_old_space_mb + cdp_pipe
        let hw_poor_low_vram = sample_hw(GraphicsSession::X11, Some(512));
        let cfg_poor = AppConfig {
            profile: ProfileMode::Dedicated,
            browser: Some(browser.clone()),
            profile_dir: Some(profile_dir.clone()),
            cdp_pipe: true,
            v8_max_old_space_mb: Some(512),
            ..Default::default()
        };
        let plan = plan_launch(&cfg_poor, &hw_poor_low_vram, Tier::Poor, 15).expect("poor plan");
        assert_eq!(plan.profile_dir, Some(profile_dir.clone()));
        assert!(plan.capabilities.isolated_flags_effective);
        assert!(plan.capabilities.cdp_supported);
        assert!(!plan.capabilities.close_to_tray);
        assert!(plan.args.contains(&format!("--user-data-dir={}", profile_dir.display())));
        assert!(plan.args.contains(&format!("--app={GEMINI_APP_URL}")));
        assert!(plan.args.contains(&"--ozone-platform=x11".to_string()));
        assert!(plan.args.contains(&"--enable-low-end-device-mode".to_string()));
        assert!(plan.args.contains(&"--process-per-site".to_string()));
        assert!(plan.args.contains(&"--renderer-process-limit=2".to_string()));
        assert!(plan.args.contains(&"--num-raster-threads=1".to_string()));
        assert!(plan.args.contains(&"--force-gpu-mem-available-mb=256".to_string()));
        assert!(plan.args.contains(&"--disable-background-networking".to_string()));
        assert!(plan.args.contains(&"--disk-cache-size=134217728".to_string()));
        assert!(plan.args.contains(&"--disable-smooth-scrolling".to_string()));
        assert!(plan.args.contains(&"--disable-gpu-rasterization".to_string()));
        assert!(plan.args.contains(&"--js-flags=--max-old-space-size=512".to_string()));
        assert!(plan.args.contains(&"--remote-debugging-pipe".to_string()));
        ensure_no_forbidden_flags(&plan.args).expect("no forbidden flags");

        // 2. Poor + vram_mib=None + no v8_max_old_space_mb -> no --disable-gpu-rasterization, no --js-flags
        let hw_poor_igpu = sample_hw(GraphicsSession::Wayland, None);
        let cfg_poor_defaults = AppConfig {
            profile: ProfileMode::Dedicated,
            browser: Some(browser.clone()),
            profile_dir: Some(profile_dir.clone()),
            cdp_pipe: false,
            v8_max_old_space_mb: None,
            ..Default::default()
        };
        let plan_igpu = plan_launch(&cfg_poor_defaults, &hw_poor_igpu, Tier::Poor, 15)
            .expect("poor igpu plan");
        assert!(!plan_igpu.args.iter().any(|a| a == "--disable-gpu-rasterization"));
        assert!(!plan_igpu.args.iter().any(|a| a.starts_with("--js-flags=")));
        assert!(!plan_igpu.args.iter().any(|a| a == "--remote-debugging-pipe"));
        assert!(!plan_igpu.args.iter().any(|a| a == "--disable-gpu"));
        ensure_no_forbidden_flags(&plan_igpu.args).expect("no forbidden flags");

        // 3. Normal tier
        let cfg_normal = AppConfig {
            profile: ProfileMode::Dedicated,
            browser: Some(browser.clone()),
            profile_dir: Some(profile_dir.clone()),
            ..Default::default()
        };
        let plan_normal = plan_launch(&cfg_normal, &hw_poor_igpu, Tier::Normal, 50)
            .expect("normal plan");
        assert!(plan_normal.args.contains(&"--num-raster-threads=2".to_string()));
        assert!(plan_normal.args.contains(&"--disable-background-networking".to_string()));
        assert!(plan_normal.args.contains(&"--disk-cache-size=268435456".to_string()));
        assert!(!plan_normal.args.iter().any(|a| a == "--enable-low-end-device-mode"));
        ensure_no_forbidden_flags(&plan_normal.args).expect("no forbidden flags");

        // 4. High tier
        let hw_high = sample_hw(GraphicsSession::Headless, Some(8192));
        let plan_high = plan_launch(&cfg_normal, &hw_high, Tier::High, 100).expect("high plan");
        assert_eq!(
            plan_high.args,
            vec![
                format!("--app={GEMINI_APP_URL}"),
                format!("--class={GEMINI_WM_CLASS}"),
                format!("--user-data-dir={}", profile_dir.display()),
            ]
        );
        ensure_no_forbidden_flags(&plan_high.args).expect("no forbidden flags");
    }

    #[test]
    fn forbidden_flags_validator_rejects_banned_switches() {
        for bad in [
            "--no-sandbox",
            "--enable-unsafe-webgpu",
            "--remote-debugging-port",
            "--remote-debugging-port=9222",
        ] {
            let err = ensure_no_forbidden_flags(&[bad.to_string()])
                .expect_err("forbidden flag must be rejected");
            assert!(matches!(err, GeminiError::InvalidConfig(_)));
        }
    }

    #[tokio::test]
    async fn spawn_plan_launches_mock_script() {
        let tmp = TempDir::new("spawn");
        let marker = tmp.path.join("ran.txt");
        let browser = tmp.path.join("mock-browser.sh");
        make_executable(
            &browser,
            &format!("#!/bin/sh\nprintf '%s\\n' \"$@\" > \"{}\"\n", marker.display()),
        );
        let profile_dir = tmp.path.join("cef-or-chromium-prof");

        let cfg = AppConfig {
            profile: ProfileMode::Dedicated,
            browser: Some(browser),
            profile_dir: Some(profile_dir.clone()),
            ..Default::default()
        };
        let hw = sample_hw(GraphicsSession::X11, None);
        let plan = plan_launch(&cfg, &hw, Tier::Normal, 50).expect("plan");

        let mut child = spawn_plan(&plan).expect("spawn mock");
        let status = child.wait().await.expect("wait");
        assert!(status.success());
        assert!(profile_dir.is_dir());
        let recorded = fs::read_to_string(&marker).expect("read marker");
        assert!(recorded.contains(&format!("--app={GEMINI_APP_URL}")));
    }
}
