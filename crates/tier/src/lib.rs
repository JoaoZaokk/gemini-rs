#![forbid(unsafe_code)]

//! Hardware tier classification and Chromium/CEF runtime flag builders.

use core_types::{
    GEMINI_APP_URL, GEMINI_WM_CLASS, GeminiError, GraphicsSession, HwInfo, ProfileMode, Result,
    Tier,
};
use std::path::Path;

/// Security-forbidden Chromium flags that must never be emitted under any configuration.
pub const FORBIDDEN_FLAGS: [&str; 3] = [
    "--no-sandbox",
    "--enable-unsafe-webgpu",
    "--remote-debugging-port",
];

/// Resolved Chromium/CEF command-line arguments and associated user-facing warnings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TierFlags {
    pub args: Vec<String>,
    pub warnings: Vec<String>,
}

/// Classifies host hardware into a performance [`Tier`] and score (`0..=100`).
pub fn classify(h: &HwInfo) -> (Tier, u8) {
    let mut s: i32 = 0;
    s += match h.ram_total_mib {
        0..=4096 => 0,
        4097..=8192 => 25,
        8193..=16384 => 40,
        _ => 50,
    };
    s += match h.threads {
        0..=2 => 0,
        3..=4 => 10,
        5..=8 => 20,
        _ => 25,
    };
    if h.simd_ok {
        s += 10;
    }
    s += match (h.vram_mib, h.igpu) {
        (Some(v), _) if v >= 4096 => 15,
        (Some(v), _) if v >= 1024 => 8,
        (_, true) => 5,
        _ => 0,
    };
    if h.mem_psi_avg10 > 10.0 {
        s -= 15;
    }
    let score = s.clamp(0, 100) as u8;
    let tier = match score {
        0..=29 => Tier::Poor,
        30..=64 => Tier::Normal,
        _ => Tier::High,
    };
    (tier, score)
}

/// Verifies that no forbidden security/privacy flag is present in `args`.
pub fn ensure_no_forbidden_flags(args: &[String]) -> Result<()> {
    for arg in args {
        for forbidden in FORBIDDEN_FLAGS {
            if arg == forbidden || arg.starts_with(&format!("{forbidden}=")) {
                return Err(GeminiError::InvalidConfig(format!(
                    "security invariant violated: forbidden flag '{arg}' emitted"
                )));
            }
        }
    }
    Ok(())
}

/// Builds Chromium launch flags according to [`Tier`], [`HwInfo`], and [`ProfileMode`].
pub fn build_browser_flags(
    tier: Tier,
    hw: &HwInfo,
    profile_mode: ProfileMode,
    profile_dir: Option<&Path>,
    cdp_pipe: bool,
    v8_max_old_space_mb: Option<u32>,
) -> Result<TierFlags> {
    let mut args = vec![
        format!("--app={GEMINI_APP_URL}"),
        format!("--class={GEMINI_WM_CLASS}"),
    ];
    let mut warnings = Vec::new();

    match hw.session {
        GraphicsSession::Wayland => args.push("--ozone-platform=wayland".to_string()),
        GraphicsSession::X11 => args.push("--ozone-platform=x11".to_string()),
        GraphicsSession::Headless | GraphicsSession::Unknown => {}
    }

    match profile_mode {
        ProfileMode::Shared => {
            if cdp_pipe {
                return Err(GeminiError::InvalidConfig(
                    "--cdp-pipe cannot be used with --profile shared; use --profile dedicated"
                        .to_string(),
                ));
            }
            warnings.push(
                "shared profile mode shares the default browser process and policies: tier tuning flags are ignored when an existing browser instance is running, and CDP / close-to-tray are not supported."
                    .to_string(),
            );
        }
        ProfileMode::Dedicated => {
            let dir = profile_dir
                .filter(|p| !p.as_os_str().is_empty())
                .ok_or_else(|| {
                    GeminiError::InvalidConfig(
                        "dedicated profile mode requires a non-empty profile_dir".to_string(),
                    )
                })?;

            args.push(format!("--user-data-dir={}", dir.display()));

            match tier {
                Tier::Poor => {
                    args.extend([
                        "--enable-low-end-device-mode".to_string(),
                        "--process-per-site".to_string(),
                        "--renderer-process-limit=2".to_string(),
                        "--num-raster-threads=1".to_string(),
                        "--force-gpu-mem-available-mb=256".to_string(),
                        "--disable-background-networking".to_string(),
                        "--disk-cache-size=134217728".to_string(),
                        "--disable-smooth-scrolling".to_string(),
                    ]);
                    if hw.vram_mib.is_some_and(|v| v < 1024) {
                        args.push("--disable-gpu-rasterization".to_string());
                    }
                    if let Some(mb) = v8_max_old_space_mb {
                        if mb == 0 {
                            return Err(GeminiError::InvalidConfig(
                                "v8_max_old_space_mb must be greater than 0".to_string(),
                            ));
                        }
                        args.push(format!("--js-flags=--max-old-space-size={mb}"));
                    }
                }
                Tier::Normal => {
                    args.extend([
                        "--num-raster-threads=2".to_string(),
                        "--disable-background-networking".to_string(),
                        "--disk-cache-size=268435456".to_string(),
                    ]);
                }
                Tier::High => {}
            }

            if cdp_pipe {
                args.push("--remote-debugging-pipe".to_string());
            }
        }
    }

    ensure_no_forbidden_flags(&args)?;

    Ok(TierFlags { args, warnings })
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_types::GpuVendor;
    use std::path::PathBuf;

    fn base_hw() -> HwInfo {
        HwInfo {
            ram_total_mib: 8192,
            threads: 4,
            simd_ok: true,
            vram_mib: None,
            igpu: true,
            mem_psi_avg10: 0.0,
            gpu_vendor: GpuVendor::Intel,
            session: GraphicsSession::Wayland,
            wayland_display: Some("wayland-0".to_string()),
            on_ac_power: Some(true),
            ..HwInfo::default()
        }
    }

    fn assert_no_forbidden_flags(args: &[String]) {
        for arg in args {
            for forbidden in FORBIDDEN_FLAGS {
                assert!(
                    arg != forbidden && !arg.starts_with(&format!("{forbidden}=")),
                    "forbidden flag emitted: {arg}"
                );
            }
        }
    }

    #[test]
    fn calibration_case_1_atom_x5_z8500() {
        let hw = HwInfo {
            ram_total_mib: 3788,
            threads: 4,
            simd_ok: false,
            vram_mib: None,
            igpu: true,
            mem_psi_avg10: 0.0,
            ..HwInfo::default()
        };
        assert_eq!(classify(&hw), (Tier::Poor, 15));
    }

    #[test]
    fn calibration_case_2_i5_6287u() {
        let hw = HwInfo {
            ram_total_mib: 7987,
            threads: 4,
            simd_ok: true,
            vram_mib: None,
            igpu: true,
            mem_psi_avg10: 0.0,
            ..HwInfo::default()
        };
        assert_eq!(classify(&hw), (Tier::Normal, 50));
    }

    #[test]
    fn calibration_case_3_high_end_desktop() {
        let hw = HwInfo {
            ram_total_mib: 32768,
            threads: 16,
            simd_ok: true,
            vram_mib: Some(8192),
            igpu: false,
            mem_psi_avg10: 0.0,
            ..HwInfo::default()
        };
        assert_eq!(classify(&hw), (Tier::High, 100));
    }

    #[test]
    fn calibration_case_4_high_psi_pressure() {
        let hw_normal = HwInfo {
            ram_total_mib: 8192,
            threads: 4,
            simd_ok: true,
            vram_mib: None,
            igpu: true,
            mem_psi_avg10: 25.0,
            ..HwInfo::default()
        };
        assert_eq!(classify(&hw_normal), (Tier::Normal, 35));

        let hw_poor = HwInfo {
            ram_total_mib: 4096,
            threads: 4,
            simd_ok: true,
            vram_mib: None,
            igpu: true,
            mem_psi_avg10: 25.0,
            ..HwInfo::default()
        };
        assert_eq!(classify(&hw_poor), (Tier::Poor, 10));
    }

    #[test]
    fn classify_clamps_minimum_to_zero() {
        let hw = HwInfo {
            ram_total_mib: 1024,
            threads: 1,
            simd_ok: false,
            vram_mib: None,
            igpu: false,
            mem_psi_avg10: 50.0,
            ..HwInfo::default()
        };
        assert_eq!(classify(&hw), (Tier::Poor, 0));
    }

    #[test]
    fn shared_mode_rejects_cdp_pipe() {
        let hw = base_hw();
        let err = build_browser_flags(
            Tier::Normal,
            &hw,
            ProfileMode::Shared,
            None,
            true,
            Some(512),
        )
        .expect_err("shared + cdp_pipe must fail");
        assert!(matches!(err, GeminiError::InvalidConfig(_)));
    }

    #[test]
    fn shared_mode_omits_user_data_dir_cdp_and_tier_flags_and_warns() {
        let hw = HwInfo {
            vram_mib: Some(512),
            session: GraphicsSession::X11,
            ..base_hw()
        };
        let profile = PathBuf::from("/tmp/should-not-appear");

        for tier in [Tier::Poor, Tier::Normal, Tier::High] {
            let flags = build_browser_flags(
                tier,
                &hw,
                ProfileMode::Shared,
                Some(&profile),
                false,
                Some(512),
            )
            .expect("shared flags");

            let expected_class = format!("--class={GEMINI_WM_CLASS}");
            assert_eq!(
                flags.args,
                vec![
                    "--app=https://gemini.google.com/app",
                    expected_class.as_str(),
                    "--ozone-platform=x11",
                ]
            );
            assert!(!flags.warnings.is_empty());
            assert!(
                flags.warnings[0].contains("shared")
                    && flags.warnings[0].contains("tier")
                    && flags.warnings[0].contains("CDP")
            );
            assert_no_forbidden_flags(&flags.args);
        }
    }

    #[test]
    fn dedicated_poor_flags_include_conditional_vram_and_v8_flags() {
        let profile = PathBuf::from("/tmp/gemini-profile");
        let low_vram_hw = HwInfo {
            vram_mib: Some(512),
            session: GraphicsSession::Wayland,
            ..base_hw()
        };

        let flags = build_browser_flags(
            Tier::Poor,
            &low_vram_hw,
            ProfileMode::Dedicated,
            Some(&profile),
            true,
            Some(768),
        )
        .expect("dedicated poor flags");

        assert!(flags.warnings.is_empty());
        assert!(
            flags
                .args
                .contains(&"--app=https://gemini.google.com/app".to_string())
        );
        assert!(flags.args.contains(&format!("--class={GEMINI_WM_CLASS}")));
        assert!(
            flags
                .args
                .contains(&"--ozone-platform=wayland".to_string())
        );
        assert!(
            flags
                .args
                .contains(&"--user-data-dir=/tmp/gemini-profile".to_string())
        );
        assert!(
            flags
                .args
                .contains(&"--enable-low-end-device-mode".to_string())
        );
        assert!(flags.args.contains(&"--process-per-site".to_string()));
        assert!(
            flags
                .args
                .contains(&"--renderer-process-limit=2".to_string())
        );
        assert!(flags.args.contains(&"--num-raster-threads=1".to_string()));
        assert!(
            flags
                .args
                .contains(&"--force-gpu-mem-available-mb=256".to_string())
        );
        assert!(
            flags
                .args
                .contains(&"--disable-background-networking".to_string())
        );
        assert!(
            flags
                .args
                .contains(&"--disk-cache-size=134217728".to_string())
        );
        assert!(
            flags
                .args
                .contains(&"--disable-smooth-scrolling".to_string())
        );
        assert!(
            flags
                .args
                .contains(&"--disable-gpu-rasterization".to_string())
        );
        assert!(
            flags
                .args
                .contains(&"--js-flags=--max-old-space-size=768".to_string())
        );
        assert!(flags.args.contains(&"--remote-debugging-pipe".to_string()));
        assert_no_forbidden_flags(&flags.args);

        // Without low VRAM (< 1024) and without v8_max_old_space_mb, neither optional flag is emitted.
        let igpu_hw = HwInfo {
            vram_mib: None,
            session: GraphicsSession::Headless,
            ..base_hw()
        };
        let flags_no_opt = build_browser_flags(
            Tier::Poor,
            &igpu_hw,
            ProfileMode::Dedicated,
            Some(&profile),
            false,
            None,
        )
        .expect("dedicated poor flags without optional");

        assert!(
            !flags_no_opt
                .args
                .contains(&"--disable-gpu-rasterization".to_string())
        );
        assert!(
            !flags_no_opt
                .args
                .iter()
                .any(|a| a.starts_with("--js-flags="))
        );
        assert!(
            !flags_no_opt
                .args
                .iter()
                .any(|a| a.starts_with("--ozone-platform="))
        );
        assert!(
            !flags_no_opt
                .args
                .contains(&"--remote-debugging-pipe".to_string())
        );
        assert_no_forbidden_flags(&flags_no_opt.args);
    }

    #[test]
    fn dedicated_normal_and_high_flags_match_spec() {
        let hw = base_hw();
        let profile = PathBuf::from("/tmp/gemini-profile");

        let normal = build_browser_flags(
            Tier::Normal,
            &hw,
            ProfileMode::Dedicated,
            Some(&profile),
            false,
            Some(1024),
        )
        .expect("normal flags");

        let expected_class = format!("--class={GEMINI_WM_CLASS}");
        assert_eq!(
            normal.args,
            vec![
                "--app=https://gemini.google.com/app",
                expected_class.as_str(),
                "--ozone-platform=wayland",
                "--user-data-dir=/tmp/gemini-profile",
                "--num-raster-threads=2",
                "--disable-background-networking",
                "--disk-cache-size=268435456",
            ]
        );
        assert_no_forbidden_flags(&normal.args);

        let high = build_browser_flags(
            Tier::High,
            &hw,
            ProfileMode::Dedicated,
            Some(&profile),
            false,
            Some(1024),
        )
        .expect("high flags");

        assert_eq!(
            high.args,
            vec![
                "--app=https://gemini.google.com/app",
                expected_class.as_str(),
                "--ozone-platform=wayland",
                "--user-data-dir=/tmp/gemini-profile",
            ]
        );
        assert_no_forbidden_flags(&high.args);
    }

    #[test]
    fn dedicated_requires_profile_dir() {
        let hw = base_hw();
        let err = build_browser_flags(Tier::High, &hw, ProfileMode::Dedicated, None, false, None)
            .expect_err("dedicated without profile_dir must fail");
        assert!(matches!(err, GeminiError::InvalidConfig(_)));
    }

    #[test]
    fn forbidden_flags_never_emitted_across_full_matrix() {
        let profile = PathBuf::from("/tmp/gemini-matrix");
        for tier in [Tier::Poor, Tier::Normal, Tier::High] {
            for mode in [ProfileMode::Shared, ProfileMode::Dedicated] {
                for cdp_pipe in [false, true] {
                    for vram_mib in [None, Some(512), Some(4096)] {
                        let mut hw = base_hw();
                        hw.vram_mib = vram_mib;
                        let res = build_browser_flags(
                            tier,
                            &hw,
                            mode,
                            Some(&profile),
                            cdp_pipe,
                            Some(512),
                        );
                        if mode == ProfileMode::Shared && cdp_pipe {
                            assert!(matches!(res, Err(GeminiError::InvalidConfig(_))));
                        } else {
                            let flags = res.expect("valid matrix entry");
                            assert_no_forbidden_flags(&flags.args);
                        }
                    }
                }
            }
        }
    }
}
