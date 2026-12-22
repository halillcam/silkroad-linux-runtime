use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use tracing::{debug, warn};

pub const VENDOR_ID_NVIDIA: u32 = 0x10de;
pub const VENDOR_ID_AMD: u32 = 0x1002;
pub const VENDOR_ID_INTEL: u32 = 0x8086;

const DRM_SYSFS_DIR: &str = "/sys/class/drm";
const KERNEL_OSRELEASE_PATH: &str = "/proc/sys/kernel/osrelease";
const PROC_LIMITS_PATH: &str = "/proc/self/limits";
const NTSYNC_DEVICE_PATH: &str = "/dev/ntsync";
const MIN_ESYNC_NOFILE_LIMIT: u64 = 524_288;

/// Known GPU vendor identifiers relevant to DXVK/Vulkan tuning.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum GpuVendor {
    Nvidia,
    Amd,
    Intel,
    Other(u32),
}

impl GpuVendor {
    pub const fn from_vendor_id(vendor_id: u32) -> Self {
        match vendor_id {
            VENDOR_ID_NVIDIA => Self::Nvidia,
            VENDOR_ID_AMD => Self::Amd,
            VENDOR_ID_INTEL => Self::Intel,
            other => Self::Other(other),
        }
    }

    pub const fn vendor_id(self) -> u32 {
        match self {
            Self::Nvidia => VENDOR_ID_NVIDIA,
            Self::Amd => VENDOR_ID_AMD,
            Self::Intel => VENDOR_ID_INTEL,
            Self::Other(id) => id,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Nvidia => "nvidia",
            Self::Amd => "amd",
            Self::Intel => "intel",
            Self::Other(_) => "other",
        }
    }

    const fn selection_priority(self) -> u8 {
        match self {
            Self::Nvidia | Self::Amd => 2,
            Self::Intel => 1,
            Self::Other(_) => 0,
        }
    }
}

/// Physical GPU class derived from Vulkan `deviceType` or sysfs heuristics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum GpuDeviceType {
    Cpu,
    Virtual,
    Unknown,
    Integrated,
    Discrete,
}

impl GpuDeviceType {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Discrete => "discrete",
            Self::Integrated => "integrated",
            Self::Virtual => "virtual",
            Self::Cpu => "cpu",
            Self::Unknown => "unknown",
        }
    }

    pub const fn is_hardware(self) -> bool {
        matches!(self, Self::Discrete | Self::Integrated)
    }

    const fn selection_priority(self) -> u8 {
        match self {
            Self::Discrete => 4,
            Self::Integrated => 3,
            Self::Virtual => 2,
            Self::Unknown => 1,
            Self::Cpu => 0,
        }
    }
}

/// GPU record merged from `/sys/class/drm` and `vulkaninfo --summary`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpuDevice {
    pub vendor: GpuVendor,
    pub device_id: u16,
    pub device_type: GpuDeviceType,
    pub vulkan_device_name: Option<String>,
    pub driver_name: Option<String>,
    pub kernel_driver: Option<String>,
    pub pci_slot: Option<String>,
    pub drm_card: Option<String>,
    pub boot_vga: Option<bool>,
}

impl GpuDevice {
    pub fn display_name(&self) -> String {
        if let Some(name) = &self.vulkan_device_name {
            return name.clone();
        }
        format!(
            "{} GPU (0x{:04x}:0x{:04x})",
            self.vendor.as_str(),
            self.vendor.vendor_id(),
            self.device_id
        )
    }

    pub fn is_nvidia_proprietary(&self) -> bool {
        self.vendor == GpuVendor::Nvidia
            && !matches!(
                self.kernel_driver.as_deref(),
                Some("nouveau") | Some("nvk")
            )
    }
}

/// Wine synchronization backend selected from `/dev/ntsync`, host kernel, and `RLIMIT_NOFILE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WineSyncMode {
    Ntsync,
    Fsync,
    Esync,
    Disabled,
}

impl WineSyncMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ntsync => "ntsync",
            Self::Fsync => "fsync",
            Self::Esync => "esync",
            Self::Disabled => "disabled",
        }
    }
}

/// Final GPU discovery and selection outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpuReport {
    pub devices: Vec<GpuDevice>,
    pub selected: Option<GpuDevice>,
    pub is_hybrid: bool,
    pub sync_mode: WineSyncMode,
    pub vulkaninfo_available: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SysfsGpu {
    vendor_id: u32,
    device_id: u16,
    kernel_driver: Option<String>,
    pci_slot: Option<String>,
    drm_card: String,
    boot_vga: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VulkanGpu {
    pub vendor_id: u32,
    pub device_id: u16,
    pub device_type: GpuDeviceType,
    pub device_name: Option<String>,
    pub driver_name: Option<String>,
}

/// Detects host GPUs via `/sys/class/drm` and `vulkaninfo --summary`, selecting the best GPU.
pub fn detect_gpus() -> GpuReport {
    let sysfs_gpus = scan_drm_sysfs(Path::new(DRM_SYSFS_DIR));
    let (vulkan_gpus, vulkaninfo_available) = query_vulkaninfo();
    let devices = merge_gpu_sources(sysfs_gpus, vulkan_gpus);
    let is_hybrid = is_hybrid_topology(&devices);
    let selected = select_best_gpu(&devices).cloned();
    let sync_mode = detect_wine_sync_mode();

    GpuReport {
        devices,
        selected,
        is_hybrid,
        sync_mode,
        vulkaninfo_available,
    }
}

/// Scans a DRM sysfs directory (typically `/sys/class/drm`) for PCI display devices.
fn scan_drm_sysfs(drm_dir: &Path) -> Vec<SysfsGpu> {
    let entries = match fs::read_dir(drm_dir) {
        Ok(entries) => entries,
        Err(err) => {
            debug!(dir = %drm_dir.display(), error = %err, "cannot read DRM sysfs directory");
            return Vec::new();
        }
    };

    let mut cards: Vec<(String, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            is_drm_card_name(&name).then(|| (name, entry.path()))
        })
        .collect();
    cards.sort_by(|a, b| a.0.cmp(&b.0));

    let mut found = Vec::new();
    for (card_name, card_path) in cards {
        let device_dir = card_path.join("device");
        if !device_dir.exists() {
            continue;
        }

        if let Some(class_hex) = read_trimmed(&device_dir.join("class")) {
            let class_code = parse_hex_u32(&class_hex);
            // PCI base class 0x03 denotes Display controller (VGA / 3D / Display).
            if let Some(code) = class_code {
                if (code >> 16) != 0x03 {
                    continue;
                }
            }
        }

        let Some(vendor_str) = read_trimmed(&device_dir.join("vendor")) else {
            continue;
        };
        let Some(device_str) = read_trimmed(&device_dir.join("device")) else {
            continue;
        };
        let (Some(vendor_id), Some(device_id)) = (parse_hex_u32(&vendor_str), parse_hex_u16(&device_str)) else {
            continue;
        };

        let boot_vga = read_trimmed(&device_dir.join("boot_vga")).and_then(|v| match v.as_str() {
            "1" => Some(true),
            "0" => Some(false),
            _ => None,
        });

        let kernel_driver = fs::read_link(device_dir.join("driver"))
            .ok()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()));

        let pci_slot = fs::canonicalize(&device_dir)
            .ok()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .filter(|name| looks_like_pci_slot(name));

        found.push(SysfsGpu {
            vendor_id,
            device_id,
            kernel_driver,
            pci_slot,
            drm_card: card_name,
            boot_vga,
        });
    }

    found
}

fn query_vulkaninfo() -> (Vec<VulkanGpu>, bool) {
    let output = match Command::new("vulkaninfo").arg("--summary").output() {
        Ok(output) => output,
        Err(err) => {
            debug!(error = %err, "vulkaninfo unavailable; relying on /sys/class/drm");
            return (Vec::new(), false);
        }
    };

    let stdout = String::from_utf8_lossy(&output.stdout);
    let parsed = parse_vulkaninfo_summary(&stdout);
    if !output.status.success() && parsed.is_empty() {
        debug!(
            status = ?output.status.code(),
            "vulkaninfo returned non-zero without GPU entries"
        );
    }
    (parsed, true)
}

/// Parses `vulkaninfo --summary` stdout into structured Vulkan physical device records.
pub fn parse_vulkaninfo_summary(text: &str) -> Vec<VulkanGpu> {
    let mut gpus = Vec::new();
    let mut current: Option<PartialVulkanGpu> = None;

    for raw_line in text.lines() {
        let line = raw_line.trim();
        if is_vulkan_gpu_header(line) {
            if let Some(done) = current.take().and_then(PartialVulkanGpu::finish) {
                gpus.push(done);
            }
            current = Some(PartialVulkanGpu::default());
            continue;
        }

        let Some(entry) = current.as_mut() else {
            continue;
        };

        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let value = value.trim();

        match key {
            "vendorID" => entry.vendor_id = parse_hex_u32(value),
            "deviceID" => entry.device_id = parse_hex_u16(value),
            "deviceType" => entry.device_type = Some(parse_vulkan_device_type(value)),
            "deviceName" if !value.is_empty() => {
                entry.device_name = Some(value.to_string());
            }
            "driverName" if !value.is_empty() => {
                entry.driver_name = Some(value.to_string());
            }
            _ => {}
        }
    }

    if let Some(done) = current.take().and_then(PartialVulkanGpu::finish) {
        gpus.push(done);
    }

    gpus
}

#[derive(Default)]
struct PartialVulkanGpu {
    vendor_id: Option<u32>,
    device_id: Option<u16>,
    device_type: Option<GpuDeviceType>,
    device_name: Option<String>,
    driver_name: Option<String>,
}

impl PartialVulkanGpu {
    fn finish(self) -> Option<VulkanGpu> {
        Some(VulkanGpu {
            vendor_id: self.vendor_id?,
            device_id: self.device_id?,
            device_type: self.device_type.unwrap_or(GpuDeviceType::Unknown),
            device_name: self.device_name,
            driver_name: self.driver_name,
        })
    }
}

fn merge_gpu_sources(sysfs: Vec<SysfsGpu>, vulkan: Vec<VulkanGpu>) -> Vec<GpuDevice> {
    let mut vk_used = vec![false; vulkan.len()];
    let total_sysfs = sysfs.len();
    let mut merged = Vec::with_capacity(sysfs.len().max(vulkan.len()));

    for card in sysfs {
        let matched_vk = vulkan.iter().enumerate().find(|(idx, vk)| {
            !vk_used[*idx] && vk.vendor_id == card.vendor_id && vk.device_id == card.device_id
        });

        let vendor = GpuVendor::from_vendor_id(card.vendor_id);
        let heuristic_type = classify_sysfs_device_type(
            vendor,
            card.kernel_driver.as_deref(),
            card.boot_vga,
            card.pci_slot.as_deref(),
            total_sysfs,
        );

        if let Some((idx, vk)) = matched_vk {
            vk_used[idx] = true;
            let device_type = if vk.device_type != GpuDeviceType::Unknown {
                vk.device_type
            } else {
                heuristic_type
            };
            merged.push(GpuDevice {
                vendor,
                device_id: card.device_id,
                device_type,
                vulkan_device_name: vk.device_name.clone(),
                driver_name: vk.driver_name.clone(),
                kernel_driver: card.kernel_driver,
                pci_slot: card.pci_slot,
                drm_card: Some(card.drm_card),
                boot_vga: card.boot_vga,
            });
        } else {
            merged.push(GpuDevice {
                vendor,
                device_id: card.device_id,
                device_type: heuristic_type,
                vulkan_device_name: None,
                driver_name: None,
                kernel_driver: card.kernel_driver,
                pci_slot: card.pci_slot,
                drm_card: Some(card.drm_card),
                boot_vga: card.boot_vga,
            });
        }
    }

    for (idx, vk) in vulkan.into_iter().enumerate() {
        if vk_used[idx] {
            continue;
        }
        merged.push(GpuDevice {
            vendor: GpuVendor::from_vendor_id(vk.vendor_id),
            device_id: vk.device_id,
            device_type: vk.device_type,
            vulkan_device_name: vk.device_name,
            driver_name: vk.driver_name,
            kernel_driver: None,
            pci_slot: None,
            drm_card: None,
            boot_vga: None,
        });
    }

    merged
}

fn classify_sysfs_device_type(
    vendor: GpuVendor,
    kernel_driver: Option<&str>,
    boot_vga: Option<bool>,
    pci_slot: Option<&str>,
    total_sysfs_gpus: usize,
) -> GpuDeviceType {
    match kernel_driver {
        Some("nvidia" | "nouveau") => return GpuDeviceType::Discrete,
        Some("i915" | "xe") => {
            if total_sysfs_gpus > 1 && boot_vga == Some(true) {
                return GpuDeviceType::Integrated;
            }
            if is_integrated_pci_slot(pci_slot) {
                return GpuDeviceType::Integrated;
            }
            return if boot_vga == Some(false) {
                GpuDeviceType::Discrete
            } else {
                GpuDeviceType::Integrated
            };
        }
        Some("amdgpu" | "radeon") => {
            if total_sysfs_gpus > 1 {
                return match boot_vga {
                    Some(true) => GpuDeviceType::Integrated,
                    Some(false) => GpuDeviceType::Discrete,
                    None if is_integrated_pci_slot(pci_slot) => GpuDeviceType::Integrated,
                    None => GpuDeviceType::Discrete,
                };
            }
            return GpuDeviceType::Discrete;
        }
        _ => {}
    }

    match (vendor, total_sysfs_gpus > 1, boot_vga) {
        (GpuVendor::Nvidia, _, _) => GpuDeviceType::Discrete,
        (_, true, Some(false)) => GpuDeviceType::Discrete,
        (_, true, Some(true)) => GpuDeviceType::Integrated,
        (GpuVendor::Intel, _, _) => GpuDeviceType::Integrated,
        _ => GpuDeviceType::Unknown,
    }
}

fn is_hybrid_topology(devices: &[GpuDevice]) -> bool {
    let hw: Vec<&GpuDevice> = devices
        .iter()
        .filter(|d| d.device_type.is_hardware())
        .collect();
    if hw.len() < 2 {
        return false;
    }

    let has_discrete = hw.iter().any(|d| d.device_type == GpuDeviceType::Discrete);
    let has_integrated = hw.iter().any(|d| d.device_type == GpuDeviceType::Integrated);
    if has_discrete && has_integrated {
        return true;
    }

    let first_vendor = hw[0].vendor;
    hw.iter().any(|d| d.vendor != first_vendor)
}

/// Selects the highest-performing GPU (preferring discrete NVIDIA/AMD over integrated GPUs).
pub fn select_best_gpu(devices: &[GpuDevice]) -> Option<&GpuDevice> {
    devices.iter().max_by(|a, b| {
        let key_a = (
            a.device_type.selection_priority(),
            a.vendor.selection_priority(),
            a.boot_vga == Some(false),
            a.vulkan_device_name.is_some(),
        );
        let key_b = (
            b.device_type.selection_priority(),
            b.vendor.selection_priority(),
            b.boot_vga == Some(false),
            b.vulkan_device_name.is_some(),
        );
        key_a
            .cmp(&key_b)
            .then_with(|| b.drm_card.cmp(&a.drm_card))
    })
}

/// Builds vendor-specific and hybrid-offload Vulkan/DXVK/Wine environment variables.
pub fn build_gpu_env(report: &GpuReport, existing_env: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();

    match report.sync_mode {
        WineSyncMode::Ntsync => {
            if !existing_env.contains_key("WINENTSYNC") {
                env.insert("WINENTSYNC".to_string(), "1".to_string());
            }
            if !existing_env.contains_key("WINEFSYNC") {
                env.insert("WINEFSYNC".to_string(), "0".to_string());
            }
            if !existing_env.contains_key("WINEESYNC") {
                env.insert("WINEESYNC".to_string(), "0".to_string());
            }
        }
        WineSyncMode::Fsync => {
            if !existing_env.contains_key("WINEFSYNC") {
                env.insert("WINEFSYNC".to_string(), "1".to_string());
            }
            if !existing_env.contains_key("WINEESYNC") {
                env.insert("WINEESYNC".to_string(), "0".to_string());
            }
        }
        WineSyncMode::Esync => {
            if !existing_env.contains_key("WINEFSYNC") {
                env.insert("WINEFSYNC".to_string(), "0".to_string());
            }
            if !existing_env.contains_key("WINEESYNC") {
                env.insert("WINEESYNC".to_string(), "1".to_string());
            }
        }
        WineSyncMode::Disabled => {
            if !existing_env.contains_key("WINEFSYNC") {
                env.insert("WINEFSYNC".to_string(), "0".to_string());
            }
            if !existing_env.contains_key("WINEESYNC") {
                env.insert("WINEESYNC".to_string(), "0".to_string());
            }
        }
    }

    if is_x11_session(existing_env) && !existing_env.contains_key("EGL_PLATFORM") {
        env.insert("EGL_PLATFORM".to_string(), "x11".to_string());
    } else if let Some(user_egl) = existing_env.get("EGL_PLATFORM") {
        env.insert("EGL_PLATFORM".to_string(), user_egl.clone());
    }

    if !existing_env.contains_key("VK_LOADER_LAYERS_DISABLE") {
        env.insert(
            "VK_LOADER_LAYERS_DISABLE".to_string(),
            "~all~".to_string(),
        );
    } else if let Some(user_vk_layers) = existing_env.get("VK_LOADER_LAYERS_DISABLE") {
        env.insert(
            "VK_LOADER_LAYERS_DISABLE".to_string(),
            user_vk_layers.clone(),
        );
    }

    let Some(selected) = &report.selected else {
        return env;
    };

    if report.is_hybrid && selected.device_type == GpuDeviceType::Discrete {
        if selected.is_nvidia_proprietary() {
            env.entry("__NV_PRIME_RENDER_OFFLOAD".to_string())
                .or_insert_with(|| "1".to_string());
            env.entry("__GLX_VENDOR_LIBRARY_NAME".to_string())
                .or_insert_with(|| "nvidia".to_string());
            env.entry("__VK_LAYER_NV_optimus".to_string())
                .or_insert_with(|| "NVIDIA_only".to_string());
        } else {
            env.entry("DRI_PRIME".to_string())
                .or_insert_with(|| "1".to_string());
        }
    }

    match selected.vendor {
        GpuVendor::Nvidia => {
            env.insert("PROTON_ENABLE_NVAPI".to_string(), "1".to_string());
            env.insert("__GL_SHADER_DISK_CACHE".to_string(), "1".to_string());
            env.insert(
                "__GL_SHADER_DISK_CACHE_SKIP_CLEANUP".to_string(),
                "1".to_string(),
            );
        }
        GpuVendor::Amd => {
            env.insert("RADV_PERFTEST".to_string(), "gpl".to_string());
            env.insert("MESA_SHADER_CACHE_MAX_SIZE".to_string(), "4G".to_string());
        }
        GpuVendor::Intel => {
            env.insert("MESA_SHADER_CACHE_MAX_SIZE".to_string(), "4G".to_string());
        }
        GpuVendor::Other(_) => {}
    }

    for key in [
        "PROTON_ENABLE_NVAPI",
        "RADV_PERFTEST",
        "DRI_PRIME",
        "__NV_PRIME_RENDER_OFFLOAD",
        "__GLX_VENDOR_LIBRARY_NAME",
        "__VK_LAYER_NV_optimus",
        "__GL_SHADER_DISK_CACHE",
        "__GL_SHADER_DISK_CACHE_SKIP_CLEANUP",
        "MESA_SHADER_CACHE_MAX_SIZE",
        "DXVK_FILTER_DEVICE_NAME",
        "EGL_PLATFORM",
        "VK_LOADER_LAYERS_DISABLE",
    ] {
        if let Some(user_val) = existing_env.get(key) {
            env.insert(key.to_string(), user_val.clone());
        }
    }

    env
}

/// Returns `true` when running inside an X11 desktop session (non-empty `DISPLAY`, not Wayland).
pub fn is_x11_session(env: &BTreeMap<String, String>) -> bool {
    let has_display = env.get("DISPLAY").is_some_and(|v| !v.trim().is_empty());
    let is_wayland_type = env
        .get("XDG_SESSION_TYPE")
        .is_some_and(|v| v.eq_ignore_ascii_case("wayland"));
    let has_wayland_display = env
        .get("WAYLAND_DISPLAY")
        .is_some_and(|v| !v.trim().is_empty());
    has_display && !is_wayland_type && !has_wayland_display
}

/// Detects `WINENTSYNC=1` (`/dev/ntsync`), then `WINEFSYNC=1` (kernel >= 5.16), or `WINEESYNC=1`.
pub fn detect_wine_sync_mode() -> WineSyncMode {
    let ntsync_available = Path::new(NTSYNC_DEVICE_PATH).exists();
    let osrelease = fs::read_to_string(KERNEL_OSRELEASE_PATH).unwrap_or_default();
    let limits = fs::read_to_string(PROC_LIMITS_PATH).unwrap_or_default();
    let mode = choose_wine_sync_mode_with_ntsync(
        ntsync_available,
        &osrelease,
        parse_nofile_soft_limit(&limits),
    );
    if mode == WineSyncMode::Disabled {
        warn!(
            kernel = osrelease.trim(),
            "neither ntsync (/dev/ntsync), fsync (kernel >= 5.16), nor esync (RLIMIT_NOFILE >= 524288) is available"
        );
    }
    mode
}

/// Pure sync-mode decision helper for deterministic testing (without `/dev/ntsync`).
pub fn choose_wine_sync_mode(osrelease: &str, nofile_soft_limit: Option<u64>) -> WineSyncMode {
    choose_wine_sync_mode_with_ntsync(false, osrelease, nofile_soft_limit)
}

/// Pure sync-mode decision helper prioritizing `/dev/ntsync` over Fsync and Esync.
pub fn choose_wine_sync_mode_with_ntsync(
    ntsync_available: bool,
    osrelease: &str,
    nofile_soft_limit: Option<u64>,
) -> WineSyncMode {
    if ntsync_available {
        return WineSyncMode::Ntsync;
    }

    if let Some((major, minor)) = parse_kernel_version(osrelease) {
        if (major, minor) >= (5, 16) {
            return WineSyncMode::Fsync;
        }
    }

    if nofile_soft_limit.is_some_and(|limit| limit >= MIN_ESYNC_NOFILE_LIMIT) {
        WineSyncMode::Esync
    } else {
        WineSyncMode::Disabled
    }
}

fn parse_kernel_version(osrelease: &str) -> Option<(u32, u32)> {
    let trimmed = osrelease.trim();
    let mut parts = trimmed.split('.');
    let major = parts.next()?.parse::<u32>().ok()?;
    let minor_raw = parts.next()?;
    let minor_digits: String = minor_raw
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    let minor = minor_digits.parse::<u32>().ok()?;
    Some((major, minor))
}

fn parse_nofile_soft_limit(limits_text: &str) -> Option<u64> {
    for line in limits_text.lines() {
        if let Some(rest) = line.strip_prefix("Max open files") {
            let token = rest.split_whitespace().next()?;
            return if token.eq_ignore_ascii_case("unlimited") {
                Some(u64::MAX)
            } else {
                token.parse::<u64>().ok()
            };
        }
    }
    None
}

fn read_trimmed(path: &Path) -> Option<String> {
    fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn is_drm_card_name(name: &str) -> bool {
    name.strip_prefix("card")
        .is_some_and(|rest| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()))
}

fn is_vulkan_gpu_header(line: &str) -> bool {
    line.strip_prefix("GPU")
        .and_then(|rest| rest.strip_suffix(':'))
        .is_some_and(|digits| !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()))
}

fn parse_vulkan_device_type(raw: &str) -> GpuDeviceType {
    match raw {
        "PHYSICAL_DEVICE_TYPE_DISCRETE_GPU" => GpuDeviceType::Discrete,
        "PHYSICAL_DEVICE_TYPE_INTEGRATED_GPU" => GpuDeviceType::Integrated,
        "PHYSICAL_DEVICE_TYPE_VIRTUAL_GPU" => GpuDeviceType::Virtual,
        "PHYSICAL_DEVICE_TYPE_CPU" => GpuDeviceType::Cpu,
        _ => GpuDeviceType::Unknown,
    }
}

fn parse_hex_u16(raw: &str) -> Option<u16> {
    let hex = raw.strip_prefix("0x").or_else(|| raw.strip_prefix("0X")).unwrap_or(raw);
    u16::from_str_radix(hex, 16).ok()
}

fn parse_hex_u32(raw: &str) -> Option<u32> {
    let hex = raw.strip_prefix("0x").or_else(|| raw.strip_prefix("0X")).unwrap_or(raw);
    u32::from_str_radix(hex, 16).ok()
}

fn looks_like_pci_slot(name: &str) -> bool {
    let bytes = name.as_bytes();
    bytes.len() == 12 && bytes[4] == b':' && bytes[7] == b':' && bytes[10] == b'.'
}

fn is_integrated_pci_slot(pci_slot: Option<&str>) -> bool {
    pci_slot.is_some_and(|slot| slot.starts_with("0000:00:02."))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn create_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("sro_gpu_test_{nanos}_{label}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn parses_vulkaninfo_summary_with_hybrid_gpus() {
        let sample = r#"
Devices:
========
GPU0:
	apiVersion         = 1.4.318
	vendorID           = 0x8086
	deviceID           = 0x9bc4
	deviceType         = PHYSICAL_DEVICE_TYPE_INTEGRATED_GPU
	deviceName         = Intel(R) UHD Graphics (CML GT2)
	driverName         = Intel open-source Mesa driver
GPU1:
	apiVersion         = 1.3.280
	vendorID           = 0x10de
	deviceID           = 0x1f99
	deviceType         = PHYSICAL_DEVICE_TYPE_DISCRETE_GPU
	deviceName         = NVIDIA GeForce GTX 1650
	driverName         = NVIDIA
"#;

        let parsed = parse_vulkaninfo_summary(sample);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].vendor_id, VENDOR_ID_INTEL);
        assert_eq!(parsed[0].device_type, GpuDeviceType::Integrated);
        assert_eq!(parsed[1].vendor_id, VENDOR_ID_NVIDIA);
        assert_eq!(parsed[1].device_type, GpuDeviceType::Discrete);
        assert_eq!(
            parsed[1].device_name.as_deref(),
            Some("NVIDIA GeForce GTX 1650")
        );
    }

    #[test]
    fn scans_mock_drm_sysfs_and_ignores_connectors() {
        let root = create_temp_dir("drm_sysfs");
        let card1_dev = root.join("card1/device");
        let card2_dev = root.join("card2/device");
        fs::create_dir_all(&card1_dev).unwrap();
        fs::create_dir_all(&card2_dev).unwrap();
        fs::create_dir_all(root.join("card1-DP-1/device")).unwrap();
        fs::write(root.join("version"), "drm").unwrap();

        fs::write(card1_dev.join("vendor"), "0x8086\n").unwrap();
        fs::write(card1_dev.join("device"), "0x9bc4\n").unwrap();
        fs::write(card1_dev.join("boot_vga"), "1\n").unwrap();
        fs::write(card1_dev.join("class"), "0x030000\n").unwrap();

        fs::write(card2_dev.join("vendor"), "0x10de\n").unwrap();
        fs::write(card2_dev.join("device"), "0x1f99\n").unwrap();
        fs::write(card2_dev.join("boot_vga"), "0\n").unwrap();
        fs::write(card2_dev.join("class"), "0x030000\n").unwrap();

        let sysfs = scan_drm_sysfs(&root);
        assert_eq!(sysfs.len(), 2);
        assert_eq!(sysfs[0].drm_card, "card1");
        assert_eq!(sysfs[0].vendor_id, VENDOR_ID_INTEL);
        assert_eq!(sysfs[0].boot_vga, Some(true));
        assert_eq!(sysfs[1].drm_card, "card2");
        assert_eq!(sysfs[1].vendor_id, VENDOR_ID_NVIDIA);
        assert_eq!(sysfs[1].boot_vga, Some(false));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn hybrid_intel_nvidia_selects_nvidia_and_sets_offload_env() {
        let sysfs = vec![
            SysfsGpu {
                vendor_id: VENDOR_ID_INTEL,
                device_id: 0x9bc4,
                kernel_driver: Some("i915".to_string()),
                pci_slot: Some("0000:00:02.0".to_string()),
                drm_card: "card1".to_string(),
                boot_vga: Some(true),
            },
            SysfsGpu {
                vendor_id: VENDOR_ID_NVIDIA,
                device_id: 0x1f99,
                kernel_driver: Some("nvidia".to_string()),
                pci_slot: Some("0000:01:00.0".to_string()),
                drm_card: "card2".to_string(),
                boot_vga: Some(false),
            },
        ];
        let vulkan = vec![
            VulkanGpu {
                vendor_id: VENDOR_ID_INTEL,
                device_id: 0x9bc4,
                device_type: GpuDeviceType::Integrated,
                device_name: Some("Intel(R) UHD Graphics (CML GT2)".to_string()),
                driver_name: Some("Intel open-source Mesa driver".to_string()),
            },
            VulkanGpu {
                vendor_id: VENDOR_ID_NVIDIA,
                device_id: 0x1f99,
                device_type: GpuDeviceType::Discrete,
                device_name: Some("NVIDIA GeForce GTX 1650".to_string()),
                driver_name: Some("NVIDIA".to_string()),
            },
        ];

        let devices = merge_gpu_sources(sysfs, vulkan);
        let report = GpuReport {
            is_hybrid: is_hybrid_topology(&devices),
            selected: select_best_gpu(&devices).cloned(),
            devices,
            sync_mode: WineSyncMode::Fsync,
            vulkaninfo_available: true,
        };

        assert!(report.is_hybrid);
        assert_eq!(report.selected.as_ref().unwrap().vendor, GpuVendor::Nvidia);

        let env = build_gpu_env(&report, &BTreeMap::new());
        assert!(
            !env.contains_key("DXVK_FILTER_DEVICE_NAME"),
            "DXVK_FILTER_DEVICE_NAME must not be auto-set (winevulkan device names can differ)"
        );
        assert_eq!(env.get("PROTON_ENABLE_NVAPI").map(String::as_str), Some("1"));
        assert_eq!(
            env.get("__NV_PRIME_RENDER_OFFLOAD").map(String::as_str),
            Some("1")
        );
        assert_eq!(
            env.get("__VK_LAYER_NV_optimus").map(String::as_str),
            Some("NVIDIA_only")
        );
        assert_eq!(env.get("WINEFSYNC").map(String::as_str), Some("1"));
        assert_eq!(env.get("WINEESYNC").map(String::as_str), Some("0"));
        assert_eq!(
            env.get("VK_LOADER_LAYERS_DISABLE").map(String::as_str),
            Some("~all~")
        );

        let mut user_env = BTreeMap::new();
        user_env.insert(
            "DXVK_FILTER_DEVICE_NAME".to_string(),
            "NVIDIA-G0".to_string(),
        );
        let env_override = build_gpu_env(&report, &user_env);
        assert_eq!(
            env_override.get("DXVK_FILTER_DEVICE_NAME").map(String::as_str),
            Some("NVIDIA-G0")
        );
    }

    #[test]
    fn hybrid_amd_igpu_plus_amd_dgpu_sets_dri_prime_and_radv_gpl() {
        let devices = merge_gpu_sources(
            vec![
                SysfsGpu {
                    vendor_id: VENDOR_ID_AMD,
                    device_id: 0x1638,
                    kernel_driver: Some("amdgpu".to_string()),
                    pci_slot: Some("0000:04:00.0".to_string()),
                    drm_card: "card0".to_string(),
                    boot_vga: Some(true),
                },
                SysfsGpu {
                    vendor_id: VENDOR_ID_AMD,
                    device_id: 0x73ff,
                    kernel_driver: Some("amdgpu".to_string()),
                    pci_slot: Some("0000:03:00.0".to_string()),
                    drm_card: "card1".to_string(),
                    boot_vga: Some(false),
                },
            ],
            Vec::new(),
        );

        let report = GpuReport {
            is_hybrid: is_hybrid_topology(&devices),
            selected: select_best_gpu(&devices).cloned(),
            devices,
            sync_mode: WineSyncMode::Esync,
            vulkaninfo_available: false,
        };

        assert!(report.is_hybrid);
        let selected = report.selected.as_ref().unwrap();
        assert_eq!(selected.vendor, GpuVendor::Amd);
        assert_eq!(selected.device_id, 0x73ff);
        assert_eq!(selected.device_type, GpuDeviceType::Discrete);

        let env = build_gpu_env(&report, &BTreeMap::new());
        assert_eq!(env.get("DRI_PRIME").map(String::as_str), Some("1"));
        assert_eq!(env.get("RADV_PERFTEST").map(String::as_str), Some("gpl"));
        assert!(!env.contains_key("DXVK_FILTER_DEVICE_NAME"));
        assert_eq!(env.get("WINEFSYNC").map(String::as_str), Some("0"));
        assert_eq!(env.get("WINEESYNC").map(String::as_str), Some("1"));
    }

    #[test]
    fn cpu_software_renderer_loses_to_hardware_intel_gpu() {
        let devices = vec![
            GpuDevice {
                vendor: GpuVendor::Other(0x10005),
                device_id: 0,
                device_type: GpuDeviceType::Cpu,
                vulkan_device_name: Some("llvmpipe".to_string()),
                driver_name: Some("llvmpipe".to_string()),
                kernel_driver: None,
                pci_slot: None,
                drm_card: None,
                boot_vga: None,
            },
            GpuDevice {
                vendor: GpuVendor::Intel,
                device_id: 0x9bc4,
                device_type: GpuDeviceType::Integrated,
                vulkan_device_name: Some("Intel(R) UHD Graphics".to_string()),
                driver_name: Some("Intel".to_string()),
                kernel_driver: Some("i915".to_string()),
                pci_slot: Some("0000:00:02.0".to_string()),
                drm_card: Some("card1".to_string()),
                boot_vga: Some(true),
            },
        ];

        assert!(!is_hybrid_topology(&devices));
        assert_eq!(select_best_gpu(&devices).unwrap().vendor, GpuVendor::Intel);
    }

    #[test]
    fn chooses_wine_sync_mode_across_kernel_and_nofile_matrix() {
        assert_eq!(
            choose_wine_sync_mode_with_ntsync(true, "6.14.0-generic", Some(1024)),
            WineSyncMode::Ntsync
        );
        assert_eq!(
            choose_wine_sync_mode("7.0.0-44-generic", Some(1024)),
            WineSyncMode::Fsync
        );
        assert_eq!(
            choose_wine_sync_mode("5.16.0-rc1", Some(1024)),
            WineSyncMode::Fsync
        );
        assert_eq!(
            choose_wine_sync_mode("5.15.100-generic", Some(524_288)),
            WineSyncMode::Esync
        );
        assert_eq!(
            choose_wine_sync_mode("5.15.100-generic", Some(4096)),
            WineSyncMode::Disabled
        );
        let sample_limits = "Limit                     Soft Limit           Hard Limit           Units\nMax open files            1048576              1048576              files\n";
        assert_eq!(parse_nofile_soft_limit(sample_limits), Some(1_048_576));

        let ntsync_report = GpuReport {
            devices: Vec::new(),
            selected: None,
            is_hybrid: false,
            sync_mode: WineSyncMode::Ntsync,
            vulkaninfo_available: false,
        };
        let env = build_gpu_env(&ntsync_report, &BTreeMap::new());
        assert_eq!(env.get("WINENTSYNC").map(String::as_str), Some("1"));
        assert_eq!(env.get("WINEFSYNC").map(String::as_str), Some("0"));
        assert_eq!(env.get("WINEESYNC").map(String::as_str), Some("0"));
    }

    #[test]
    fn sets_egl_platform_x11_only_on_x11_sessions_and_preserves_override() {
        let report = GpuReport {
            devices: Vec::new(),
            selected: None,
            is_hybrid: false,
            sync_mode: WineSyncMode::Fsync,
            vulkaninfo_available: false,
        };

        let mut x11_env = BTreeMap::new();
        x11_env.insert("DISPLAY".to_string(), ":0".to_string());
        x11_env.insert("XDG_SESSION_TYPE".to_string(), "x11".to_string());
        assert_eq!(
            build_gpu_env(&report, &x11_env)
                .get("EGL_PLATFORM")
                .map(String::as_str),
            Some("x11")
        );

        let mut wayland_env = BTreeMap::new();
        wayland_env.insert("DISPLAY".to_string(), ":0".to_string());
        wayland_env.insert("WAYLAND_DISPLAY".to_string(), "wayland-0".to_string());
        assert!(!build_gpu_env(&report, &wayland_env).contains_key("EGL_PLATFORM"));

        x11_env.insert("EGL_PLATFORM".to_string(), "surfaceless".to_string());
        assert_eq!(
            build_gpu_env(&report, &x11_env)
                .get("EGL_PLATFORM")
                .map(String::as_str),
            Some("surfaceless")
        );
    }
}
