#![forbid(unsafe_code)]

//! Host hardware, cgroup v2, PSI, DRM GPU, power supply, and graphical session probing.

use core_types::{GpuVendor, GraphicsSession, HwInfo};
use std::fs;
use std::path::Path;

const BYTES_PER_MIB: u64 = 1024 * 1024;
const KIB_PER_MIB: u64 = 1024;

/// Probes the current Linux host and returns hardware and session telemetry.
pub fn probe_hw() -> HwInfo {
    let meminfo_mib = fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|s| parse_meminfo_total_mib(&s));
    let cgroup_mem_mib = fs::read_to_string("/sys/fs/cgroup/memory.max")
        .ok()
        .and_then(|s| parse_cgroup_memory_max_mib(&s));

    let ram_total_mib = match (meminfo_mib, cgroup_mem_mib) {
        (Some(total), Some(limit)) => total.min(limit),
        (Some(total), None) => total,
        (None, Some(limit)) => limit,
        (None, None) => 0,
    };

    let host_threads = std::thread::available_parallelism()
        .map(usize::from)
        .unwrap_or(1);
    let cgroup_threads = fs::read_to_string("/sys/fs/cgroup/cpu.max")
        .ok()
        .and_then(|s| parse_cgroup_cpu_max_threads(&s));
    let threads = match cgroup_threads {
        Some(limit) if limit > 0 => host_threads.min(limit),
        _ => host_threads,
    };

    let simd_ok = detect_simd_ok();

    let (vram_mib, igpu, gpu_vendor, gpu_vendors) = detect_drm_gpus_with_nvidia_proc(
        Path::new("/sys/class/drm"),
        Path::new("/proc/driver/nvidia/gpus"),
    );

    let mem_psi_avg10 = fs::read_to_string("/proc/pressure/memory")
        .ok()
        .map(|s| parse_psi_avg10(&s))
        .unwrap_or(0.0);

    let xdg_session = std::env::var("XDG_SESSION_TYPE").ok();
    let wayland_env = std::env::var("WAYLAND_DISPLAY").ok();
    let display_env = std::env::var("DISPLAY").ok();
    let (session, wayland_display) = detect_session_from_env(
        xdg_session.as_deref(),
        wayland_env.as_deref(),
        display_env.as_deref(),
    );

    let on_ac_power = detect_ac_power_from_root(Path::new("/sys/class/power_supply"));

    HwInfo {
        ram_total_mib,
        threads,
        simd_ok,
        vram_mib,
        igpu,
        mem_psi_avg10,
        gpu_vendor,
        gpu_vendors,
        cgroup_cpu_limit: cgroup_threads,
        cgroup_memory_max_mib: cgroup_mem_mib,
        session,
        wayland_display,
        on_ac_power,
    }
}

/// Alias for [`probe_hw`] kept for caller compatibility.
pub fn probe_host() -> HwInfo {
    probe_hw()
}

/// Detects runtime baseline-compatible SIMD capabilities (`avx2` on `x86_64`, `neon` on `aarch64`).
pub fn detect_simd_ok() -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        std::arch::is_x86_feature_detected!("avx2")
    }
    #[cfg(target_arch = "aarch64")]
    {
        std::arch::is_aarch64_feature_detected!("neon")
    }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    {
        false
    }
}

/// Parses `MemTotal` from `/proc/meminfo` contents and returns total RAM in MiB.
pub fn parse_meminfo_total_mib(contents: &str) -> Option<u64> {
    for line in contents.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("MemTotal:") {
            let value_str = rest.split_whitespace().next()?;
            let kib: u64 = value_str.parse().ok()?;
            return Some(kib / KIB_PER_MIB);
        }
    }
    None
}

/// Parses `/sys/fs/cgroup/memory.max` contents and returns the memory cap in MiB, or `None` for `"max"`.
pub fn parse_cgroup_memory_max_mib(contents: &str) -> Option<u64> {
    let trimmed = contents.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("max") {
        return None;
    }
    let bytes: u64 = trimmed.parse().ok()?;
    Some(bytes / BYTES_PER_MIB)
}

/// Parses `/sys/fs/cgroup/cpu.max` (`<quota> <period>`) and returns the effective thread cap.
pub fn parse_cgroup_cpu_max_threads(contents: &str) -> Option<usize> {
    let mut parts = contents.split_whitespace();
    let quota_str = parts.next()?;
    let period_str = parts.next()?;

    if quota_str.eq_ignore_ascii_case("max") {
        return None;
    }

    let quota: u64 = quota_str.parse().ok()?;
    let period: u64 = period_str.parse().ok()?;
    if quota == 0 || period == 0 {
        return None;
    }

    usize::try_from(quota.div_ceil(period)).ok()
}

/// Parses `some avg10=<f32>` from `/proc/pressure/memory`, returning `0.0` if missing or invalid.
pub fn parse_psi_avg10(contents: &str) -> f32 {
    for line in contents.lines() {
        let mut tokens = line.split_whitespace();
        if tokens.next() != Some("some") {
            continue;
        }
        for token in tokens {
            if let Some(val) = token.strip_prefix("avg10=")
                && let Ok(parsed) = val.parse::<f32>()
                && parsed.is_finite()
                && parsed >= 0.0
            {
                return parsed;
            }
        }
    }
    0.0
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct GpuCandidate {
    vram_mib: Option<u64>,
    igpu: bool,
    vendor: GpuVendor,
}

impl GpuCandidate {
    fn priority_key(&self) -> (u8, u64, u8) {
        let has_vram = u8::from(self.vram_mib.is_some());
        let vram = self.vram_mib.unwrap_or(0);
        let discrete_rank = match (!self.igpu, self.vendor) {
            (true, GpuVendor::Nvidia | GpuVendor::Amd) => 3,
            (true, _) => 2,
            (false, GpuVendor::Intel | GpuVendor::Amd | GpuVendor::Nvidia) => 1,
            (false, GpuVendor::Unknown) => 0,
        };
        (has_vram, vram, discrete_rank)
    }
}

/// Detects GPU vendor, discrete VRAM (in MiB), and iGPU flag from a DRM sysfs directory
/// (such as `/sys/class/drm`).
pub fn detect_drm_gpu_from_root(drm_class_dir: &Path) -> (Option<u64>, bool, GpuVendor) {
    let (vram, igpu, primary, _) = detect_drm_gpus_with_nvidia_proc(drm_class_dir, Path::new("/nonexistent"));
    (vram, igpu, primary)
}

/// Detects GPU from a DRM sysfs directory and falls back to an NVIDIA `/proc/driver/nvidia/gpus`
/// directory if DRM exposes no recognized GPU or lacks NVIDIA VRAM info.
pub fn detect_drm_gpu_with_nvidia_proc(
    drm_class_dir: &Path,
    nvidia_gpus_dir: &Path,
) -> (Option<u64>, bool, GpuVendor) {
    let (vram, igpu, primary, _) = detect_drm_gpus_with_nvidia_proc(drm_class_dir, nvidia_gpus_dir);
    (vram, igpu, primary)
}

/// Detects primary GPU details plus all unique recognized PCI GPU vendors.
pub fn detect_drm_gpus_with_nvidia_proc(
    drm_class_dir: &Path,
    nvidia_gpus_dir: &Path,
) -> (Option<u64>, bool, GpuVendor, Vec<GpuVendor>) {
    let mut best: Option<GpuCandidate> = None;
    let mut vendors: Vec<GpuVendor> = Vec::new();
    let nvidia_proc_vram = detect_nvidia_proc_vram(nvidia_gpus_dir);
    let nvidia_proc_present = nvidia_proc_vram.is_some() || has_nvidia_proc_gpu(nvidia_gpus_dir);

    if let Ok(entries) = fs::read_dir(drm_class_dir) {
        for entry in entries.flatten() {
            let file_name = entry.file_name();
            let name = file_name.to_string_lossy();
            if !name.starts_with("card") || name.contains('-') {
                continue;
            }

            let device_dir = entry.path().join("device");
            let vendor_raw = match fs::read_to_string(device_dir.join("vendor")) {
                Ok(v) => v,
                Err(_) => continue,
            };

            let vendor = parse_pci_vendor(&vendor_raw);
            if vendor != GpuVendor::Unknown && !vendors.contains(&vendor) {
                vendors.push(vendor);
            }

            let mut vram_mib = fs::read_to_string(device_dir.join("mem_info_vram_total"))
                .ok()
                .and_then(|s| s.trim().parse::<u64>().ok())
                .map(|bytes| bytes / BYTES_PER_MIB);

            if vendor == GpuVendor::Nvidia && vram_mib.is_none() {
                vram_mib = nvidia_proc_vram;
            }

            let candidate = match vendor {
                GpuVendor::Amd => match vram_mib {
                    Some(vram) => GpuCandidate {
                        vram_mib: Some(vram),
                        igpu: false,
                        vendor: GpuVendor::Amd,
                    },
                    None => GpuCandidate {
                        vram_mib: None,
                        igpu: true,
                        vendor: GpuVendor::Amd,
                    },
                },
                GpuVendor::Intel => GpuCandidate {
                    vram_mib: None,
                    igpu: true,
                    vendor: GpuVendor::Intel,
                },
                GpuVendor::Nvidia => GpuCandidate {
                    vram_mib,
                    igpu: false,
                    vendor: GpuVendor::Nvidia,
                },
                GpuVendor::Unknown => GpuCandidate {
                    vram_mib,
                    igpu: vram_mib.is_none(),
                    vendor: GpuVendor::Unknown,
                },
            };

            if best.is_none_or(|prev| candidate.priority_key() > prev.priority_key()) {
                best = Some(candidate);
            }
        }
    }

    if nvidia_proc_present && !vendors.contains(&GpuVendor::Nvidia) {
        vendors.push(GpuVendor::Nvidia);
    }

    if let Some(best_gpu) = best {
        return (best_gpu.vram_mib, best_gpu.igpu, best_gpu.vendor, vendors);
    }

    if nvidia_proc_present {
        return (nvidia_proc_vram, false, GpuVendor::Nvidia, vendors);
    }

    (None, false, GpuVendor::Unknown, vendors)
}

fn parse_pci_vendor(raw: &str) -> GpuVendor {
    match raw.trim().to_ascii_lowercase().as_str() {
        "0x10de" => GpuVendor::Nvidia,
        "0x1002" => GpuVendor::Amd,
        "0x8086" => GpuVendor::Intel,
        _ => GpuVendor::Unknown,
    }
}

/// Parses VRAM (MiB) from `/proc/driver/nvidia/gpus/*/information` if present.
pub fn parse_nvidia_information_vram_mib(text: &str) -> Option<u64> {
    for line in text.lines() {
        let lower = line.to_ascii_lowercase();
        let interesting = lower.contains("frame buffer")
            || lower.contains("video memory")
            || lower.contains("dedicated video memory")
            || (lower.contains("memory") && lower.contains(':'));
        if !interesting {
            continue;
        }
        if let Some((_, value)) = line.split_once(':') {
            for field in value.split_whitespace() {
                if let Ok(mb) = field.trim().parse::<u64>() {
                    return Some(mb);
                }
            }
        }
    }
    None
}

fn detect_nvidia_proc_vram(nvidia_gpus_dir: &Path) -> Option<u64> {
    let entries = fs::read_dir(nvidia_gpus_dir).ok()?;
    let mut max_vram: Option<u64> = None;
    for entry in entries.flatten() {
        if let Ok(text) = fs::read_to_string(entry.path().join("information"))
            && let Some(mb) = parse_nvidia_information_vram_mib(&text)
        {
            max_vram = Some(max_vram.map_or(mb, |cur| cur.max(mb)));
        }
    }
    max_vram
}

fn has_nvidia_proc_gpu(nvidia_gpus_dir: &Path) -> bool {
    let Ok(entries) = fs::read_dir(nvidia_gpus_dir) else {
        return false;
    };
    entries
        .flatten()
        .any(|entry| entry.path().join("information").is_file())
}

/// Detects the active Linux graphical session and optional `WAYLAND_DISPLAY` socket name.
pub fn detect_session_from_env(
    xdg_session_type: Option<&str>,
    wayland_display: Option<&str>,
    display: Option<&str>,
) -> (GraphicsSession, Option<String>) {
    let wl = wayland_display
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let disp = display.map(str::trim).filter(|s| !s.is_empty());
    let xdg = xdg_session_type
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());

    match xdg.as_deref() {
        Some("wayland") => (GraphicsSession::Wayland, wl),
        Some("x11") => (GraphicsSession::X11, None),
        Some("tty") | Some("headless") => (GraphicsSession::Headless, None),
        Some(_) => {
            if wl.is_some() {
                (GraphicsSession::Wayland, wl)
            } else if disp.is_some() {
                (GraphicsSession::X11, None)
            } else {
                (GraphicsSession::Unknown, None)
            }
        }
        None => {
            if wl.is_some() {
                (GraphicsSession::Wayland, wl)
            } else if disp.is_some() {
                (GraphicsSession::X11, None)
            } else {
                (GraphicsSession::Headless, None)
            }
        }
    }
}

/// Detects whether the host is on AC power from a `power_supply` sysfs directory
/// (such as `/sys/class/power_supply`). Returns `None` when no AC/mains status files exist.
pub fn detect_ac_power_from_root(power_supply_dir: &Path) -> Option<bool> {
    let entries = fs::read_dir(power_supply_dir).ok()?;
    let mut saw_online = false;

    for entry in entries.flatten() {
        let supply_dir = entry.path();
        if let Ok(supply_type) = fs::read_to_string(supply_dir.join("type"))
            && supply_type.trim().eq_ignore_ascii_case("Battery")
        {
            continue;
        }

        if let Ok(online) = fs::read_to_string(supply_dir.join("online")) {
            match online.trim() {
                "1" => return Some(true),
                "0" => saw_online = true,
                _ => {}
            }
        }
    }

    if saw_online { Some(false) } else { None }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct TempDir {
        path: std::path::PathBuf,
    }

    impl TempDir {
        fn new(prefix: &str) -> Self {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("system time")
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "gemini_rs_probe_test_{prefix}_{}_{}",
                std::process::id(),
                nanos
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
    fn parses_meminfo_total_mib() {
        let fixture = "\
MemTotal:       16384000 kB
MemFree:         4123456 kB
MemAvailable:   10240000 kB
";
        assert_eq!(parse_meminfo_total_mib(fixture), Some(16000));

        let atom_fixture = "MemTotal:        3879680 kB\n";
        assert_eq!(parse_meminfo_total_mib(atom_fixture), Some(3788));

        assert_eq!(parse_meminfo_total_mib("MemFree: 1000 kB\n"), None);
        assert_eq!(parse_meminfo_total_mib("MemTotal: invalid kB\n"), None);
    }

    #[test]
    fn parses_cgroup_memory_max_mib() {
        assert_eq!(parse_cgroup_memory_max_mib("max\n"), None);
        assert_eq!(parse_cgroup_memory_max_mib("  MAX "), None);
        assert_eq!(parse_cgroup_memory_max_mib(""), None);
        assert_eq!(parse_cgroup_memory_max_mib("4294967296\n"), Some(4096));
        assert_eq!(parse_cgroup_memory_max_mib("2147483648"), Some(2048));
        assert_eq!(parse_cgroup_memory_max_mib("not_a_number"), None);
    }

    #[test]
    fn parses_cgroup_cpu_max_threads() {
        assert_eq!(parse_cgroup_cpu_max_threads("max 100000\n"), None);
        assert_eq!(parse_cgroup_cpu_max_threads("200000 100000\n"), Some(2));
        assert_eq!(parse_cgroup_cpu_max_threads("400000 100000\n"), Some(4));
        assert_eq!(parse_cgroup_cpu_max_threads("50000 100000\n"), Some(1));
        assert_eq!(parse_cgroup_cpu_max_threads("250000 100000\n"), Some(3));
        assert_eq!(parse_cgroup_cpu_max_threads("0 100000\n"), None);
        assert_eq!(parse_cgroup_cpu_max_threads("100000 0\n"), None);
        assert_eq!(parse_cgroup_cpu_max_threads("malformed"), None);
    }

    #[test]
    fn parses_psi_avg10() {
        let calm = "\
some avg10=0.42 avg60=0.10 avg300=0.05 total=12345
full avg10=0.00 avg60=0.00 avg300=0.00 total=0
";
        assert!((parse_psi_avg10(calm) - 0.42).abs() < 1e-5);

        let stressed = "some avg10=25.50 avg60=18.20 avg300=9.10 total=999999\n";
        assert!((parse_psi_avg10(stressed) - 25.50).abs() < 1e-5);

        let missing = "full avg10=12.00 avg60=1.00 avg300=0.00 total=10\n";
        assert_eq!(parse_psi_avg10(missing), 0.0);
        assert_eq!(parse_psi_avg10(""), 0.0);
    }

    #[test]
    fn detects_amd_discrete_gpu_from_drm_tree() {
        let dir = TempDir::new("amd_gpu");
        let dev = dir.path.join("card0/device");
        fs::create_dir_all(&dev).unwrap();
        fs::write(dev.join("vendor"), "0x1002\n").unwrap();
        fs::write(dev.join("mem_info_vram_total"), "8589934592\n").unwrap();

        let (vram, igpu, vendor) = detect_drm_gpu_from_root(&dir.path);
        assert_eq!(vram, Some(8192));
        assert!(!igpu);
        assert_eq!(vendor, GpuVendor::Amd);
    }

    #[test]
    fn detects_intel_igpu_from_drm_tree() {
        let dir = TempDir::new("intel_igpu");
        let dev = dir.path.join("card0/device");
        fs::create_dir_all(&dev).unwrap();
        fs::write(dev.join("vendor"), "0x8086\n").unwrap();
        // Connector entry should be ignored safely.
        fs::create_dir_all(dir.path.join("card0-DP-1")).unwrap();

        let (vram, igpu, vendor) = detect_drm_gpu_from_root(&dir.path);
        assert_eq!(vram, None);
        assert!(igpu);
        assert_eq!(vendor, GpuVendor::Intel);
    }

    #[test]
    fn detects_nvidia_gpu_from_drm_tree_and_prefers_discrete_over_igpu() {
        let dir = TempDir::new("hybrid_nv");
        let intel_dev = dir.path.join("card0/device");
        fs::create_dir_all(&intel_dev).unwrap();
        fs::write(intel_dev.join("vendor"), "0x8086\n").unwrap();

        let nv_dev = dir.path.join("card1/device");
        fs::create_dir_all(&nv_dev).unwrap();
        fs::write(nv_dev.join("vendor"), "0x10de\n").unwrap();

        let (vram, igpu, vendor) = detect_drm_gpu_from_root(&dir.path);
        assert_eq!(vram, None);
        assert!(!igpu);
        assert_eq!(vendor, GpuVendor::Nvidia);
    }

    #[test]
    fn detects_nvidia_proc_fallback_and_unknown_fallback() {
        let drm = TempDir::new("empty_drm");
        let nv_proc = TempDir::new("nv_proc");

        assert_eq!(
            detect_drm_gpu_with_nvidia_proc(&drm.path, &nv_proc.path),
            (None, false, GpuVendor::Unknown)
        );

        let gpu_info_dir = nv_proc.path.join("0000:01:00.0");
        fs::create_dir_all(&gpu_info_dir).unwrap();
        fs::write(
            gpu_info_dir.join("information"),
            "Model: \t NVIDIA GeForce RTX 4070\n",
        )
        .unwrap();

        assert_eq!(
            detect_drm_gpu_with_nvidia_proc(&drm.path, &nv_proc.path),
            (None, false, GpuVendor::Nvidia)
        );

        fs::write(
            gpu_info_dir.join("information"),
            "Model: \t NVIDIA GeForce RTX 4070\nVideo Memory: \t 12288 MB\n",
        )
        .unwrap();
        let (vram, igpu, vendor, vendors) =
            detect_drm_gpus_with_nvidia_proc(&drm.path, &nv_proc.path);
        assert_eq!(vram, Some(12288));
        assert!(!igpu);
        assert_eq!(vendor, GpuVendor::Nvidia);
        assert_eq!(vendors, vec![GpuVendor::Nvidia]);
    }

    #[test]
    fn detects_multiple_gpu_vendors_and_parses_nvidia_vram() {
        let drm = TempDir::new("multi_gpu");
        let amd_dev = drm.path.join("card0/device");
        let nv_dev = drm.path.join("card1/device");
        fs::create_dir_all(&amd_dev).unwrap();
        fs::create_dir_all(&nv_dev).unwrap();
        fs::write(amd_dev.join("vendor"), "0x1002\n").unwrap();
        fs::write(amd_dev.join("mem_info_vram_total"), "2147483648\n").unwrap();
        fs::write(nv_dev.join("vendor"), "0x10de\n").unwrap();

        let nv_proc = TempDir::new("multi_nv_proc");
        let nv_info = nv_proc.path.join("0000:01:00.0");
        fs::create_dir_all(&nv_info).unwrap();
        fs::write(
            nv_info.join("information"),
            "Model: \t NVIDIA GeForce RTX 3090\nFrame Buffer: \t 24576 MB\n",
        )
        .unwrap();

        let (vram, igpu, primary, vendors) =
            detect_drm_gpus_with_nvidia_proc(&drm.path, &nv_proc.path);
        assert_eq!(vram, Some(24576));
        assert!(!igpu);
        assert_eq!(primary, GpuVendor::Nvidia);
        assert!(vendors.contains(&GpuVendor::Amd));
        assert!(vendors.contains(&GpuVendor::Nvidia));
    }

    #[test]
    fn detects_graphical_session_from_env() {
        assert_eq!(
            detect_session_from_env(Some("wayland"), Some("wayland-0"), Some(":0")),
            (GraphicsSession::Wayland, Some("wayland-0".to_string()))
        );
        assert_eq!(
            detect_session_from_env(Some("x11"), None, Some(":0")),
            (GraphicsSession::X11, None)
        );
        assert_eq!(
            detect_session_from_env(None, Some("wayland-1"), None),
            (GraphicsSession::Wayland, Some("wayland-1".to_string()))
        );
        assert_eq!(
            detect_session_from_env(None, None, Some(":99")),
            (GraphicsSession::X11, None)
        );
        assert_eq!(
            detect_session_from_env(Some("tty"), None, None),
            (GraphicsSession::Headless, None)
        );
        assert_eq!(
            detect_session_from_env(None, None, None),
            (GraphicsSession::Headless, None)
        );
        assert_eq!(
            detect_session_from_env(Some("mir"), None, None),
            (GraphicsSession::Unknown, None)
        );
    }

    #[test]
    fn detects_ac_power_from_sysfs_tree() {
        let dir = TempDir::new("power");
        assert_eq!(detect_ac_power_from_root(&dir.path), None);

        let bat = dir.path.join("BAT0");
        fs::create_dir_all(&bat).unwrap();
        fs::write(bat.join("type"), "Battery\n").unwrap();
        fs::write(bat.join("status"), "Discharging\n").unwrap();
        assert_eq!(detect_ac_power_from_root(&dir.path), None);

        let ac = dir.path.join("AC");
        fs::create_dir_all(&ac).unwrap();
        fs::write(ac.join("type"), "Mains\n").unwrap();
        fs::write(ac.join("online"), "0\n").unwrap();
        assert_eq!(detect_ac_power_from_root(&dir.path), Some(false));

        fs::write(ac.join("online"), "1\n").unwrap();
        assert_eq!(detect_ac_power_from_root(&dir.path), Some(true));
    }
}
