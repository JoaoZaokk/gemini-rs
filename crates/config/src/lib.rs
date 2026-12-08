#![forbid(unsafe_code)]

//! Configuration loading and precedence (`defaults < config.toml < env < CLI`).

use core_types::{BackendKind, GeminiError, ProfileMode, Result, Tier};
use directories::BaseDirs;
use serde::{Deserialize, Deserializer, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

const DEFAULT_SHORTCUT: &str = "Ctrl+Alt+G";

/// Complete runtime configuration for `gemini-rs`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub backend: BackendKind,
    pub profile: ProfileMode,
    #[serde(
        deserialize_with = "deserialize_tier_opt",
        serialize_with = "serialize_tier_opt"
    )]
    pub tier: Option<Tier>,
    pub browser: Option<PathBuf>,
    pub profile_dir: Option<PathBuf>,
    pub shortcut: String,
    pub cdp_pipe: bool,
    pub v8_max_old_space_mb: Option<u32>,
    pub no_tray: bool,
    pub no_hotkey: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            backend: BackendKind::Auto,
            profile: ProfileMode::Dedicated,
            tier: None,
            browser: None,
            profile_dir: None,
            shortcut: DEFAULT_SHORTCUT.to_string(),
            cdp_pipe: false,
            v8_max_old_space_mb: None,
            no_tray: false,
            no_hotkey: false,
        }
    }
}

/// Optional CLI overrides applied with highest precedence on top of [`AppConfig`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CliOverrides {
    pub backend: Option<BackendKind>,
    pub profile: Option<ProfileMode>,
    /// `Some(None)` forces `--tier auto`; `Some(Some(t))` pins a specific tier.
    pub tier: Option<Option<Tier>>,
    pub browser: Option<PathBuf>,
    pub profile_dir: Option<PathBuf>,
    pub shortcut: Option<String>,
    pub cdp_pipe: Option<bool>,
    pub v8_max_old_space_mb: Option<u32>,
    pub no_tray: Option<bool>,
    pub no_hotkey: Option<bool>,
}

impl AppConfig {
    /// Parses a TOML configuration string into [`AppConfig`].
    pub fn from_toml_str(contents: &str) -> Result<Self> {
        toml::from_str(contents)
            .map_err(|err| GeminiError::InvalidConfig(format!("failed to parse config.toml: {err}")))
    }

    /// Loads configuration from `path`. If the file does not exist, returns [`AppConfig::default()`].
    pub fn load_from_path(path: &Path) -> Result<Self> {
        match fs::read_to_string(path) {
            Ok(contents) => Self::from_toml_str(&contents),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(err) => Err(GeminiError::Io(err)),
        }
    }

    /// Loads configuration from `$XDG_CONFIG_HOME/gemini-rs/config.toml`, then overlays
    /// environment variables and CLI overrides.
    pub fn load(cli: &CliOverrides) -> Result<Self> {
        let path = config_file_path();
        let mut cfg = Self::load_from_path(&path)?;
        cfg.apply_env()?;
        cfg.apply_cli(cli);
        cfg.validate()?;
        Ok(cfg)
    }

    /// Applies environment variable overrides (`GEMINI_BROWSER_BIN`, `GEMINI_TIER`,
    /// `GEMINI_BACKEND`, `GEMINI_PROFILE`).
    pub fn apply_env(&mut self) -> Result<()> {
        self.apply_env_with(|key| std::env::var(key).ok())
    }

    /// Pure, testable environment overlay accepting a lookup function.
    pub fn apply_env_with<F>(&mut self, get_var: F) -> Result<()>
    where
        F: Fn(&str) -> Option<String>,
    {
        if let Some(val) = get_var("GEMINI_BROWSER_BIN")
            && !val.trim().is_empty()
        {
            self.browser = Some(PathBuf::from(val));
        }

        if let Some(val) = get_var("GEMINI_TIER")
            && !val.trim().is_empty()
        {
            self.tier = parse_tier_override(&val)?;
        }

        if let Some(val) = get_var("GEMINI_BACKEND")
            && !val.trim().is_empty()
        {
            self.backend = val.parse()?;
        }

        if let Some(val) = get_var("GEMINI_PROFILE")
            && !val.trim().is_empty()
        {
            self.profile = val.parse()?;
        }

        Ok(())
    }

    /// Applies CLI flag overrides on top of file and environment configuration.
    pub fn apply_cli(&mut self, cli: &CliOverrides) {
        if let Some(backend) = cli.backend {
            self.backend = backend;
        }
        if let Some(profile) = cli.profile {
            self.profile = profile;
        }
        if let Some(tier) = cli.tier {
            self.tier = tier;
        }
        if let Some(ref browser) = cli.browser {
            self.browser = Some(browser.clone());
        }
        if let Some(ref profile_dir) = cli.profile_dir {
            self.profile_dir = Some(profile_dir.clone());
        }
        if let Some(ref shortcut) = cli.shortcut {
            self.shortcut = shortcut.clone();
        }
        if let Some(cdp_pipe) = cli.cdp_pipe {
            self.cdp_pipe = cdp_pipe;
        }
        if let Some(mb) = cli.v8_max_old_space_mb {
            self.v8_max_old_space_mb = Some(mb);
        }
        if let Some(no_tray) = cli.no_tray {
            self.no_tray = no_tray;
        }
        if let Some(no_hotkey) = cli.no_hotkey {
            self.no_hotkey = no_hotkey;
        }
    }

    /// Validates cross-field configuration invariants.
    pub fn validate(&self) -> Result<()> {
        if self.profile == ProfileMode::Shared && self.cdp_pipe {
            return Err(GeminiError::InvalidConfig(
                "--cdp-pipe cannot be used with --profile shared (use --profile dedicated)"
                    .to_string(),
            ));
        }
        if let Some(0) = self.v8_max_old_space_mb {
            return Err(GeminiError::InvalidConfig(
                "--v8-max-old-space-mb must be greater than 0".to_string(),
            ));
        }
        Ok(())
    }

    /// Resolves the effective dedicated Chromium profile directory.
    pub fn effective_profile_dir(&self) -> PathBuf {
        self.profile_dir
            .clone()
            .unwrap_or_else(default_profile_dir)
    }
}

/// Resolves `$XDG_CONFIG_HOME/gemini-rs/config.toml`, checking `XDG_CONFIG_HOME` first.
pub fn config_file_path() -> PathBuf {
    let xdg = std::env::var("XDG_CONFIG_HOME").ok();
    let base = BaseDirs::new().map(|dirs| dirs.config_dir().to_path_buf());
    config_file_path_from(xdg.as_deref(), base.as_deref())
}

/// Resolves `$XDG_DATA_HOME/gemini-rs/profile`, checking `XDG_DATA_HOME` first.
pub fn default_profile_dir() -> PathBuf {
    let xdg = std::env::var("XDG_DATA_HOME").ok();
    let base = BaseDirs::new().map(|dirs| dirs.data_local_dir().to_path_buf());
    data_subdir_from(xdg.as_deref(), base.as_deref(), "profile")
}

/// Resolves `$XDG_DATA_HOME/gemini-rs/cef-profile`, checking `XDG_DATA_HOME` first.
pub fn default_cef_profile_dir() -> PathBuf {
    let xdg = std::env::var("XDG_DATA_HOME").ok();
    let base = BaseDirs::new().map(|dirs| dirs.data_local_dir().to_path_buf());
    data_subdir_from(xdg.as_deref(), base.as_deref(), "cef-profile")
}

fn config_file_path_from(xdg_config_home: Option<&str>, base_config_dir: Option<&Path>) -> PathBuf {
    let root = xdg_config_home
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| base_config_dir.map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from(".config"));
    root.join("gemini-rs").join("config.toml")
}

fn data_subdir_from(
    xdg_data_home: Option<&str>,
    base_data_dir: Option<&Path>,
    leaf: &str,
) -> PathBuf {
    let root = xdg_data_home
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| base_data_dir.map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from(".local/share"));
    root.join("gemini-rs").join(leaf)
}

/// Parses `"auto"` as `None`, or a concrete [`Tier`] as `Some(tier)`.
pub fn parse_tier_override(raw: &str) -> Result<Option<Tier>> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "auto" => Ok(None),
        _ => raw.parse::<Tier>().map(Some),
    }
}

fn deserialize_tier_opt<'de, D>(deserializer: D) -> std::result::Result<Option<Tier>, D::Error>
where
    D: Deserializer<'de>,
{
    let opt = Option::<String>::deserialize(deserializer)?;
    match opt {
        None => Ok(None),
        Some(raw) => parse_tier_override(&raw).map_err(serde::de::Error::custom),
    }
}

fn serialize_tier_opt<S>(
    tier: &Option<Tier>,
    serializer: S,
) -> std::result::Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    match tier {
        Some(t) => t.serialize(serializer),
        None => serializer.serialize_str("auto"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn defaults_match_spec() {
        let cfg = AppConfig::default();
        assert_eq!(cfg.backend, BackendKind::Auto);
        assert_eq!(cfg.profile, ProfileMode::Dedicated);
        assert_eq!(cfg.tier, None);
        assert_eq!(cfg.browser, None);
        assert_eq!(cfg.profile_dir, None);
        assert_eq!(cfg.shortcut, "Ctrl+Alt+G");
        assert!(!cfg.cdp_pipe);
        assert_eq!(cfg.v8_max_old_space_mb, None);
        assert!(!cfg.no_tray);
        assert!(!cfg.no_hotkey);
    }

    #[test]
    fn toml_parsing_partial_and_full() {
        let partial = r#"
            backend = "chromium"
            tier = "auto"
            no_tray = true
        "#;
        let cfg = AppConfig::from_toml_str(partial).expect("parse partial TOML");
        assert_eq!(cfg.backend, BackendKind::Chromium);
        assert_eq!(cfg.profile, ProfileMode::Dedicated);
        assert_eq!(cfg.tier, None);
        assert!(cfg.no_tray);
        assert!(!cfg.no_hotkey);

        let full = r#"
            backend = "cef"
            profile = "shared"
            tier = "poor"
            browser = "/opt/google/chrome/chrome"
            profile_dir = "/tmp/gemini-prof"
            shortcut = "Super+G"
            cdp_pipe = false
            v8_max_old_space_mb = 512
            no_tray = true
            no_hotkey = true
        "#;
        let cfg = AppConfig::from_toml_str(full).expect("parse full TOML");
        assert_eq!(cfg.backend, BackendKind::Cef);
        assert_eq!(cfg.profile, ProfileMode::Shared);
        assert_eq!(cfg.tier, Some(Tier::Poor));
        assert_eq!(
            cfg.browser,
            Some(PathBuf::from("/opt/google/chrome/chrome"))
        );
        assert_eq!(cfg.profile_dir, Some(PathBuf::from("/tmp/gemini-prof")));
        assert_eq!(cfg.shortcut, "Super+G");
        assert!(!cfg.cdp_pipe);
        assert_eq!(cfg.v8_max_old_space_mb, Some(512));
        assert!(cfg.no_tray);
        assert!(cfg.no_hotkey);
    }

    #[test]
    fn toml_rejects_invalid_tier() {
        let bad = r#"tier = "turbo""#;
        let err = AppConfig::from_toml_str(bad).expect_err("invalid tier must fail");
        assert!(matches!(err, GeminiError::InvalidConfig(_)));
    }

    #[test]
    fn env_and_cli_override_precedence() {
        let mut cfg = AppConfig::from_toml_str(
            r#"
            backend = "chromium"
            profile = "shared"
            tier = "high"
            browser = "/usr/bin/chromium"
            "#,
        )
        .expect("parse TOML");

        let env = HashMap::from([
            ("GEMINI_BROWSER_BIN", "/opt/google/chrome/chrome"),
            ("GEMINI_TIER", "normal"),
            ("GEMINI_BACKEND", "auto"),
            ("GEMINI_PROFILE", "dedicated"),
        ]);
        cfg.apply_env_with(|k| env.get(k).map(|v| (*v).to_string()))
            .expect("apply env");

        assert_eq!(cfg.backend, BackendKind::Auto);
        assert_eq!(cfg.profile, ProfileMode::Dedicated);
        assert_eq!(cfg.tier, Some(Tier::Normal));
        assert_eq!(
            cfg.browser,
            Some(PathBuf::from("/opt/google/chrome/chrome"))
        );

        let cli = CliOverrides {
            backend: Some(BackendKind::Chromium),
            tier: Some(None),
            cdp_pipe: Some(true),
            v8_max_old_space_mb: Some(768),
            no_tray: Some(true),
            ..Default::default()
        };
        cfg.apply_cli(&cli);

        assert_eq!(cfg.backend, BackendKind::Chromium);
        assert_eq!(cfg.tier, None);
        assert!(cfg.cdp_pipe);
        assert_eq!(cfg.v8_max_old_space_mb, Some(768));
        assert!(cfg.no_tray);
    }

    #[test]
    fn shared_profile_with_cdp_pipe_fails_validation() {
        let cfg = AppConfig {
            profile: ProfileMode::Shared,
            cdp_pipe: true,
            ..Default::default()
        };
        let err = cfg.validate().expect_err("shared + cdp_pipe must fail");
        assert!(matches!(err, GeminiError::InvalidConfig(_)));
    }

    #[test]
    fn xdg_config_home_takes_precedence_over_base_dirs() {
        let resolved = config_file_path_from(
            Some("/tmp/custom-xdg-config"),
            Some(Path::new("/home/user/.config")),
        );
        assert_eq!(
            resolved,
            PathBuf::from("/tmp/custom-xdg-config/gemini-rs/config.toml")
        );

        let fallback = config_file_path_from(None, Some(Path::new("/home/user/.config")));
        assert_eq!(
            fallback,
            PathBuf::from("/home/user/.config/gemini-rs/config.toml")
        );
    }

    #[test]
    fn load_from_missing_and_existing_file() {
        let uniq = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let temp_dir = std::env::temp_dir().join(format!("gemini-rs-cfg-test-{uniq}"));
        let cfg_path = temp_dir.join("config.toml");

        let missing = AppConfig::load_from_path(&cfg_path).expect("missing returns default");
        assert_eq!(missing, AppConfig::default());

        fs::create_dir_all(&temp_dir).expect("mkdir");
        fs::write(&cfg_path, "tier = \"poor\"\nno_hotkey = true\n").expect("write");

        let loaded = AppConfig::load_from_path(&cfg_path).expect("load written file");
        assert_eq!(loaded.tier, Some(Tier::Poor));
        assert!(loaded.no_hotkey);

        let _ = fs::remove_dir_all(&temp_dir);
    }
}
