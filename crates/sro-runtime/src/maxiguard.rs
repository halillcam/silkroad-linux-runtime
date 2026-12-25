use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use tracing::{info, warn};

use crate::prefix::upsert_registry_section_values;
use crate::RuntimeError;

pub const ACPI_SUBDIR: &str = "acpi";
pub const SYSFS_ACPI_TABLES_DIR: &str = "/sys/firmware/acpi/tables";
pub const REQUIRED_ACPI_TABLES: &[&str] = &["APIC", "DSDT", "FACP", "MCFG"];

const DISK_CLASS_GUID: &str = "{4d36e967-e325-11ce-bfc1-08002be10318}";
const DISK_INTERFACE_GUID: &str = "{53f56307-b6bf-11d0-94f2-00a0c91efb8b}";
const CDROM_INTERFACE_GUID: &str = "{53f56308-b6bf-11d0-94f2-00a0c91efb8b}";
const DISK_INSTANCE_ID: &str = "4&1a2b3c4d&0&000000";

/// Core Windows font slot mapped to legal open-source Linux TrueType fallbacks when absent.
#[derive(Debug, Clone, Copy)]
pub struct CoreFontSlot {
    pub file_name: &'static str,
    pub reg_name: &'static str,
    pub fallbacks: &'static [&'static str],
}

/// 15 core `.ttf` font slots required by MaxiGuard/GoldenLib UI and DirectX/GDI overlays.
pub const CORE_FONT_SLOTS: &[CoreFontSlot] = &[
    CoreFontSlot {
        file_name: "tahoma.ttf",
        reg_name: "Tahoma (TrueType)",
        fallbacks: &["tahoma.ttf", "DejaVuSans.ttf", "LiberationSans-Regular.ttf", "NotoSans-Regular.ttf"],
    },
    CoreFontSlot {
        file_name: "tahomabd.ttf",
        reg_name: "Tahoma Bold (TrueType)",
        fallbacks: &["tahomabd.ttf", "DejaVuSans-Bold.ttf", "LiberationSans-Bold.ttf", "NotoSans-Bold.ttf"],
    },
    CoreFontSlot {
        file_name: "arial.ttf",
        reg_name: "Arial (TrueType)",
        fallbacks: &["arial.ttf", "LiberationSans-Regular.ttf", "DejaVuSans.ttf", "FreeSans.ttf"],
    },
    CoreFontSlot {
        file_name: "arialbd.ttf",
        reg_name: "Arial Bold (TrueType)",
        fallbacks: &["arialbd.ttf", "LiberationSans-Bold.ttf", "DejaVuSans-Bold.ttf", "FreeSansBold.ttf"],
    },
    CoreFontSlot {
        file_name: "segoeui.ttf",
        reg_name: "Segoe UI (TrueType)",
        fallbacks: &["segoeui.ttf", "NotoSans-Regular.ttf", "DejaVuSans.ttf", "LiberationSans-Regular.ttf"],
    },
    CoreFontSlot {
        file_name: "segoeuib.ttf",
        reg_name: "Segoe UI Bold (TrueType)",
        fallbacks: &["segoeuib.ttf", "NotoSans-Bold.ttf", "DejaVuSans-Bold.ttf", "LiberationSans-Bold.ttf"],
    },
    CoreFontSlot {
        file_name: "seguisb.ttf",
        reg_name: "Segoe UI Semibold (TrueType)",
        fallbacks: &["seguisb.ttf", "NotoSans-SemiBold.ttf", "NotoSans-Bold.ttf", "DejaVuSans-Bold.ttf", "LiberationSans-Bold.ttf"],
    },
    CoreFontSlot {
        file_name: "times.ttf",
        reg_name: "Times New Roman (TrueType)",
        fallbacks: &["times.ttf", "LiberationSerif-Regular.ttf", "DejaVuSerif.ttf", "FreeSerif.ttf"],
    },
    CoreFontSlot {
        file_name: "timesbd.ttf",
        reg_name: "Times New Roman Bold (TrueType)",
        fallbacks: &["timesbd.ttf", "LiberationSerif-Bold.ttf", "DejaVuSerif-Bold.ttf", "FreeSerifBold.ttf"],
    },
    CoreFontSlot {
        file_name: "consola.ttf",
        reg_name: "Consolas (TrueType)",
        fallbacks: &["consola.ttf", "DejaVuSansMono.ttf", "LiberationMono-Regular.ttf", "NotoSansMono-Regular.ttf"],
    },
    CoreFontSlot {
        file_name: "cour.ttf",
        reg_name: "Courier New (TrueType)",
        fallbacks: &["cour.ttf", "LiberationMono-Regular.ttf", "DejaVuSansMono.ttf", "FreeMono.ttf"],
    },
    CoreFontSlot {
        file_name: "courbd.ttf",
        reg_name: "Courier New Bold (TrueType)",
        fallbacks: &["courbd.ttf", "LiberationMono-Bold.ttf", "DejaVuSansMono-Bold.ttf", "FreeMonoBold.ttf"],
    },
    CoreFontSlot {
        file_name: "lucon.ttf",
        reg_name: "Lucida Console (TrueType)",
        fallbacks: &["lucon.ttf", "DejaVuSansMono.ttf", "LiberationMono-Regular.ttf", "FreeMono.ttf"],
    },
    CoreFontSlot {
        file_name: "micross.ttf",
        reg_name: "Microsoft Sans Serif (TrueType)",
        fallbacks: &["micross.ttf", "DejaVuSans.ttf", "LiberationSans-Regular.ttf", "NotoSans-Regular.ttf"],
    },
    CoreFontSlot {
        file_name: "georgia.ttf",
        reg_name: "Georgia (TrueType)",
        fallbacks: &["georgia.ttf", "DejaVuSerif.ttf", "LiberationSerif-Regular.ttf", "FreeSerif.ttf"],
    },
];

/// Physical disk metadata discovered dynamically from Linux `lsblk`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostDiskInfo {
    pub name: String,
    pub vendor: String,
    pub product: String,
    pub model: String,
    pub serial: String,
    pub bus_type: String,
    pub size: String,
}

impl HostDiskInfo {
    pub fn pnp_vendor(&self) -> String {
        sanitize_pnp_token(&self.vendor, 16)
    }

    pub fn pnp_product(&self) -> String {
        sanitize_pnp_token(&self.product, 24)
    }
}

/// Outcome of checking/bridging host ACPI tables into `<data_root>/acpi/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AcpiBridgeStatus {
    ReadyCached(usize),
    Bridged(usize),
    Partial {
        present: Vec<String>,
        missing: Vec<String>,
    },
    PermissionDenied {
        missing: Vec<String>,
    },
    Unavailable {
        missing: Vec<String>,
    },
}

impl AcpiBridgeStatus {
    pub fn is_complete(&self) -> bool {
        matches!(self, Self::ReadyCached(_) | Self::Bridged(_))
    }

    pub fn short_label(&self) -> String {
        match self {
            Self::ReadyCached(n) => format!("ACPI OK ({n}/4 cached)"),
            Self::Bridged(n) => format!("ACPI OK ({n}/4 bridged)"),
            Self::Partial { present, missing } => {
                format!("ACPI {}/4 (missing {})", present.len(), missing.join(","))
            }
            Self::PermissionDenied { .. } => "ACPI needs sudo bridge".to_string(),
            Self::Unavailable { .. } => "ACPI unavailable".to_string(),
        }
    }
}

/// Queries host disks via `lsblk -d -P -o NAME,VENDOR,MODEL,TRAN,SIZE,SERIAL` and chooses primary NVMe/SATA disk.
pub fn detect_primary_host_disk() -> Option<HostDiskInfo> {
    let output = Command::new("lsblk")
        .args(["-d", "-P", "-o", "NAME,VENDOR,MODEL,TRAN,SIZE,SERIAL"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let disks = parse_lsblk_pairs(&stdout);
    select_primary_disk(&disks).cloned()
}

/// Parses `lsblk -d -P` key="value" output lines into structured disk records.
pub fn parse_lsblk_pairs(output: &str) -> Vec<HostDiskInfo> {
    let mut disks = Vec::new();
    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let fields = parse_key_value_pairs(trimmed);
        let name = fields.get("NAME").cloned().unwrap_or_default();
        if name.is_empty() || name.starts_with("loop") || name.starts_with("zram") || name.starts_with("sr") {
            continue;
        }
        let raw_model = fields.get("MODEL").cloned().unwrap_or_default();
        if raw_model.is_empty() {
            continue;
        }
        let raw_vendor = fields.get("VENDOR").cloned().unwrap_or_default();
        let (vendor, product) = split_disk_vendor_product(&raw_vendor, &raw_model);
        let serial = fields.get("SERIAL").cloned().unwrap_or_default();
        let bus_type = fields
            .get("TRAN")
            .filter(|v| !v.is_empty())
            .cloned()
            .unwrap_or_else(|| {
                if name.starts_with("nvme") {
                    "nvme".to_string()
                } else {
                    "sata".to_string()
                }
            });
        let size = fields.get("SIZE").cloned().unwrap_or_default();

        disks.push(HostDiskInfo {
            name,
            vendor,
            product,
            model: raw_model,
            serial,
            bus_type,
            size,
        });
    }
    disks
}

/// Picks the best real host disk, preferring NVMe over SATA over other buses.
pub fn select_primary_disk(disks: &[HostDiskInfo]) -> Option<&HostDiskInfo> {
    disks.iter().max_by_key(|d| {
        let bus_score = match d.bus_type.to_ascii_lowercase().as_str() {
            "nvme" => 3u8,
            "sata" => 2u8,
            "sas" | "scsi" => 1u8,
            _ => 0u8,
        };
        let has_serial = u8::from(!d.serial.is_empty());
        (bus_score, has_serial)
    })
}

fn parse_key_value_pairs(line: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    let bytes = line.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let key_start = i;
        while i < bytes.len() && bytes[i] != b'=' {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let key = line[key_start..i].trim().to_ascii_uppercase();
        i += 1; // skip '='
        let val = if i < bytes.len() && bytes[i] == b'"' {
            i += 1;
            let mut buf = String::new();
            while i < bytes.len() && bytes[i] != b'"' {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    i += 1;
                }
                buf.push(bytes[i] as char);
                i += 1;
            }
            if i < bytes.len() {
                i += 1;
            }
            buf
        } else {
            let start = i;
            while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            line[start..i].to_string()
        };
        map.insert(key, val.trim().to_string());
    }
    map
}

fn split_disk_vendor_product(raw_vendor: &str, raw_model: &str) -> (String, String) {
    let vendor_clean = raw_vendor.trim();
    if !vendor_clean.is_empty() && !vendor_clean.eq_ignore_ascii_case("ATA") {
        return (title_case_token(vendor_clean), raw_model.trim().to_string());
    }
    if let Some((first, rest)) = raw_model.trim().split_once(char::is_whitespace) {
        let rest_trimmed = rest.trim();
        if !rest_trimmed.is_empty() {
            return (title_case_token(first), rest_trimmed.to_string());
        }
    }
    ("NVMe".to_string(), raw_model.trim().to_string())
}

fn title_case_token(token: &str) -> String {
    let mut chars = token.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let mut out = String::with_capacity(token.len());
    out.push(first.to_ascii_uppercase());
    for ch in chars {
        out.push(ch.to_ascii_lowercase());
    }
    out
}

fn sanitize_pnp_token(raw: &str, max_len: usize) -> String {
    let mut out = String::new();
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            out.push(ch);
        } else if ch.is_ascii_whitespace() && !out.ends_with('_') {
            out.push('_');
        }
        if out.len() >= max_len {
            break;
        }
    }
    let trimmed = out.trim_matches('_');
    if trimmed.is_empty() {
        "Disk".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Exports dynamic disk identity env vars consumed by `wine-sro-custom`'s `mountmgr`.
pub fn apply_disk_env(env: &mut BTreeMap<String, String>, host_env: &BTreeMap<String, String>, disk: &HostDiskInfo) {
    let pairs = [
        ("SRO_DISK_VENDOR", disk.vendor.as_str()),
        ("SRO_DISK_MODEL", disk.model.as_str()),
        ("SRO_DISK_SERIAL", disk.serial.as_str()),
        ("SRO_DISK_BUS", disk.bus_type.as_str()),
    ];
    for (key, value) in pairs {
        if !value.is_empty() && !host_env.contains_key(key) {
            env.insert(key.to_string(), value.to_string());
        }
    }
}

/// Encodes a Windows `REG_MULTI_SZ` string list into Wine's `str(7):"..."` UTF-16LE registry syntax.
fn encode_reg_multi_sz(values: &[String]) -> String {
    let mut units = Vec::new();
    for val in values {
        for ch in val.chars() {
            units.push(ch);
        }
        units.push('\0');
    }
    units.push('\0');

    let mut escaped = String::with_capacity(units.len() * 2 + 12);
    escaped.push_str("str(7):\"");
    for ch in units {
        match ch {
            '\0' => escaped.push_str("\\0"),
            '\\' => escaped.push_str("\\\\"),
            '"' => escaped.push_str("\\\""),
            c => escaped.push(c),
        }
    }
    escaped.push('"');
    escaped
}

/// Idempotently writes Storage PnP (`DiskClassGuid`, `Enum\SCSI`, `CdRomClassGuid`) keys into `system.reg`.
pub fn apply_storage_pnp_to_system_reg(
    system_reg_path: &Path,
    disk: &HostDiskInfo,
) -> Result<bool, RuntimeError> {
    if let Some(parent) = system_reg_path.parent() {
        fs::create_dir_all(parent)?;
    }

    let original = fs::read_to_string(system_reg_path)
        .unwrap_or_else(|_| "WINE REGISTRY Version 2\n;; Managed by sro-runtime\n\n".to_string());

    let ven = disk.pnp_vendor();
    let prod = disk.pnp_product();
    let dev_key = format!("Disk&Ven_{ven}&Prod_{prod}");
    let dev_instance_upper = format!(
        "SCSI\\DISK&VEN_{}&PROD_{}\\{DISK_INSTANCE_ID}",
        ven.to_ascii_uppercase(),
        prod.to_ascii_uppercase()
    );
    let sym_link = format!(
        "\\\\?\\SCSI#DISK&VEN_{}&PROD_{}#{DISK_INSTANCE_ID}#{{{}}}",
        ven.to_ascii_uppercase(),
        prod.to_ascii_uppercase(),
        DISK_INTERFACE_GUID.trim_matches(['{', '}']).to_ascii_uppercase()
    );
    let iface_section = format!(
        "[System\\\\ControlSet001\\\\Control\\\\DeviceClasses\\\\{DISK_INTERFACE_GUID}\\\\##?#SCSI#{dev_key}#{DISK_INSTANCE_ID}#{DISK_INTERFACE_GUID}]"
    );
    let iface_hash = format!(
        "[System\\\\ControlSet001\\\\Control\\\\DeviceClasses\\\\{DISK_INTERFACE_GUID}\\\\##?#SCSI#{dev_key}#{DISK_INSTANCE_ID}#{DISK_INTERFACE_GUID}\\\\#]"
    );
    let iface_ctrl = format!(
        "[System\\\\ControlSet001\\\\Control\\\\DeviceClasses\\\\{DISK_INTERFACE_GUID}\\\\##?#SCSI#{dev_key}#{DISK_INSTANCE_ID}#{DISK_INTERFACE_GUID}\\\\#\\\\Control]"
    );
    let enum_section =
        format!("[System\\\\ControlSet001\\\\Enum\\\\SCSI\\\\{dev_key}\\\\{DISK_INSTANCE_ID}]");

    let mut reg = upsert_registry_section_values(
        &original,
        &format!("[System\\\\ControlSet001\\\\Control\\\\Class\\\\{DISK_CLASS_GUID}]"),
        &[("Class", "DiskDrive")],
    );
    reg = upsert_registry_section_values(
        &reg,
        &format!("[System\\\\ControlSet001\\\\Control\\\\Class\\\\{DISK_CLASS_GUID}\\\\0000]"),
        &[
            ("DriverDesc", "Disk drive"),
            ("MatchingDeviceId", "gendisk"),
            ("ProviderName", "Microsoft"),
        ],
    );
    reg = upsert_registry_section_values(&reg, &iface_section, &[("DeviceInstance", &dev_instance_upper)]);
    reg = upsert_registry_section_values(&reg, &iface_hash, &[("SymbolicLink", &sym_link)]);
    reg = upsert_registry_section_raw(
        &reg,
        &iface_ctrl,
        &[("Linked", "dword:00000001")],
    );
    reg = upsert_registry_section_raw(
        &reg,
        &format!("[System\\\\ControlSet001\\\\Control\\\\DeviceClasses\\\\{CDROM_INTERFACE_GUID}]"),
        &[],
    );

    let hw_id = encode_reg_multi_sz(&[
        format!("SCSI\\Disk{ven}{prod}"),
        "GenDisk".to_string(),
    ]);
    let driver_val = format!("{DISK_CLASS_GUID}\\0000");
    let friendly = format!("\"{}\"", disk.model.replace('\\', "\\\\").replace('"', "\\\""));
    let class_guid_val = format!("\"{DISK_CLASS_GUID}\"");
    let driver_quoted = format!("\"{}\"", driver_val.replace('\\', "\\\\"));

    reg = upsert_registry_section_raw(
        &reg,
        &enum_section,
        &[
            ("Capabilities", "dword:00000000"),
            ("Class", "\"DiskDrive\""),
            ("ClassGUID", &class_guid_val),
            ("ConfigFlags", "dword:00000000"),
            ("DeviceDesc", "\"Disk drive\""),
            ("Driver", &driver_quoted),
            ("FriendlyName", &friendly),
            ("HardwareID", &hw_id),
            ("Mfg", "\"(Standard disk drives)\""),
            ("Service", "\"disk\""),
        ],
    );

    if reg == original && system_reg_path.exists() {
        return Ok(false);
    }
    fs::write(system_reg_path, reg)?;
    Ok(true)
}

/// Bridges `APIC`, `DSDT`, `FACP`, and `MCFG` ACPI tables into `<data_root>/acpi/`.
pub fn bridge_acpi_tables(data_root: &Path, sysfs_acpi_dir: &Path) -> AcpiBridgeStatus {
    let dest_dir = data_root.join(ACPI_SUBDIR);
    let _ = fs::create_dir_all(&dest_dir);

    let mut present = Vec::new();
    let mut missing = Vec::new();
    let mut bridged = 0usize;
    let mut permission_denied = false;

    for table in REQUIRED_ACPI_TABLES {
        let dst = dest_dir.join(table);
        if dst.metadata().is_ok_and(|m| m.is_file() && m.len() > 0) {
            present.push((*table).to_string());
            continue;
        }

        let src = sysfs_acpi_dir.join(table);
        match fs::read(&src) {
            Ok(bytes) if !bytes.is_empty() => {
                if fs::write(&dst, bytes).is_ok() {
                    present.push((*table).to_string());
                    bridged += 1;
                } else {
                    missing.push((*table).to_string());
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
                permission_denied = true;
                missing.push((*table).to_string());
            }
            _ => {
                missing.push((*table).to_string());
            }
        }
    }

    if missing.is_empty() {
        if bridged > 0 {
            info!(dir = %dest_dir.display(), bridged, "bridged host ACPI tables");
            AcpiBridgeStatus::Bridged(present.len())
        } else {
            AcpiBridgeStatus::ReadyCached(present.len())
        }
    } else if permission_denied && present.is_empty() {
        warn!(
            dir = %dest_dir.display(),
            "host ACPI tables require elevated read permission; see docs for copying APIC/DSDT/FACP/MCFG"
        );
        AcpiBridgeStatus::PermissionDenied { missing }
    } else if !present.is_empty() {
        AcpiBridgeStatus::Partial { present, missing }
    } else {
        AcpiBridgeStatus::Unavailable { missing }
    }
}

/// Copies (never `Z:\` symlinks) open-source Linux TTF fallbacks into the 15 core Windows font slots.
pub fn provision_core_fonts_from_roots(
    fonts_dir: &Path,
    search_roots: &[PathBuf],
) -> Result<usize, RuntimeError> {
    fs::create_dir_all(fonts_dir)?;
    let mut index: BTreeMap<String, PathBuf> = BTreeMap::new();
    for root in search_roots {
        index_ttf_files(root, 4, &mut index);
    }

    let mut copied = 0usize;
    for slot in CORE_FONT_SLOTS {
        let dst = fonts_dir.join(slot.file_name);
        let exact_src = index.get(&slot.file_name.to_ascii_lowercase());
        if is_regular_non_empty_file(&dst) {
            // Upgrade previously provisioned fallback fonts (e.g. Liberation copied as arial.ttf)
            // when a genuine exact-filename TTF (from GE-Proton / Wine / msttcorefonts) is available,
            // while never downgrading a genuine Microsoft tahoma.ttf (>= 200 KB) to Wine's 144 KB stub.
            let should_upgrade = exact_src.is_some_and(|src| {
                let src_len = fs::metadata(src).map(|m| m.len()).unwrap_or(0);
                let dst_len = fs::metadata(&dst).map(|m| m.len()).unwrap_or(0);
                let is_tahoma_downgrade = slot.file_name.starts_with("tahoma")
                    && dst_len >= 200_000
                    && src_len < 200_000;
                src_len > 0 && src_len != dst_len && !is_tahoma_downgrade
            });
            if !should_upgrade {
                continue;
            }
            if let Some(src) = exact_src {
                if fs::copy(src, &dst).is_ok() {
                    copied += 1;
                }
            }
            continue;
        }
        // Replace broken or Z:\ symlinks with real copied files so Win32/MaxiGuard GDI loads cleanly.
        let src_opt = slot
            .fallbacks
            .iter()
            .find_map(|candidate| index.get(&candidate.to_ascii_lowercase()));
        if let Some(src) = src_opt {
            if fs::symlink_metadata(&dst).is_ok_and(|m| m.file_type().is_symlink()) {
                let _ = fs::remove_file(&dst);
            }
            if fs::copy(src, &dst).is_ok() {
                copied += 1;
            }
        }
    }

    Ok(copied)
}

fn is_regular_non_empty_file(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .is_ok_and(|m| m.file_type().is_file() && m.len() > 0)
}

fn index_ttf_files(dir: &Path, depth_remaining: usize, out: &mut BTreeMap<String, PathBuf>) {
    if depth_remaining == 0 || !dir.is_dir() {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_dir() {
            index_ttf_files(&path, depth_remaining - 1, out);
        } else if ft.is_file() || (ft.is_symlink() && path.is_file()) {
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if name.ends_with(".ttf") {
                out.entry(name).or_insert(path);
            }
        }
    }
}

/// Additional font registry aliases required by WPF/.NET HTML renderers.
pub const WPF_FONT_REG_ALIASES: &[(&str, &str)] = &[
    ("Verdana (TrueType)", "arial.ttf"),
    ("Calibri (TrueType)", "segoeui.ttf"),
];

/// Registers every present core `.ttf` slot using bare filenames inside `system.reg`
/// (`HKLM\Software\Microsoft\Windows NT\CurrentVersion\Fonts`).
pub fn apply_core_fonts_to_system_reg(
    system_reg_path: &Path,
    fonts_dir: &Path,
) -> Result<bool, RuntimeError> {
    if let Some(parent) = system_reg_path.parent() {
        fs::create_dir_all(parent)?;
    }

    let mut entries: Vec<(&str, &str)> = CORE_FONT_SLOTS
        .iter()
        .filter(|slot| fonts_dir.join(slot.file_name).exists())
        .map(|slot| (slot.reg_name, slot.file_name))
        .collect();
    for &(reg_name, file_name) in WPF_FONT_REG_ALIASES {
        if fonts_dir.join(file_name).exists() {
            entries.push((reg_name, file_name));
        }
    }
    if entries.is_empty() {
        return Ok(false);
    }

    let original = fs::read_to_string(system_reg_path)
        .unwrap_or_else(|_| "WINE REGISTRY Version 2\n;; Managed by sro-runtime\n\n".to_string());
    let updated = upsert_registry_section_values(
        &original,
        "[Software\\\\Microsoft\\\\Windows NT\\\\CurrentVersion\\\\Fonts]",
        &entries,
    );
    if updated == original && system_reg_path.exists() {
        return Ok(false);
    }
    fs::write(system_reg_path, updated)?;
    Ok(true)
}

/// Enables ClearType font smoothing in `user.reg` (`[Control Panel\\Desktop]`).
pub fn apply_cleartype_to_user_reg(user_reg_path: &Path) -> Result<bool, RuntimeError> {
    if let Some(parent) = user_reg_path.parent() {
        fs::create_dir_all(parent)?;
    }

    let original = fs::read_to_string(user_reg_path)
        .unwrap_or_else(|_| "WINE REGISTRY Version 2\n;; Managed by sro-runtime\n\n".to_string());
    let updated = upsert_registry_section_raw(
        &original,
        "[Control Panel\\\\Desktop]",
        &[
            ("FontSmoothing", "\"2\""),
            ("FontSmoothingGamma", "dword:00000578"),
            ("FontSmoothingOrientation", "dword:00000001"),
            ("FontSmoothingType", "dword:00000002"),
        ],
    );
    if updated == original && user_reg_path.exists() {
        return Ok(false);
    }
    fs::write(user_reg_path, updated)?;
    Ok(true)
}

/// Inserts or updates raw typed registry entries (`dword:...`, `str(7):...`, or quoted strings).
pub fn upsert_registry_section_raw(
    content: &str,
    section_header: &str,
    entries: &[(&str, &str)],
) -> String {
    let header_lower = section_header.to_ascii_lowercase();
    let lines: Vec<&str> = content.lines().collect();
    let section_start = lines.iter().position(|line| {
        let lower = line.trim().to_ascii_lowercase();
        lower == header_lower
            || lower
                .strip_prefix(&header_lower)
                .is_some_and(|rest| rest.starts_with(' '))
    });

    let Some(start_idx) = section_start else {
        let mut out = content.to_string();
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        if !out.ends_with("\n\n") {
            out.push('\n');
        }
        out.push_str(section_header);
        out.push_str(" 0\n");
        let sorted: BTreeMap<String, (&str, &str)> = entries
            .iter()
            .map(|(k, v)| (k.to_ascii_lowercase(), (*k, *v)))
            .collect();
        for (_, (key, raw_val)) in sorted {
            out.push_str(&format!("\"{key}\"={raw_val}\n"));
        }
        return out;
    };

    let end_idx = lines[start_idx + 1..]
        .iter()
        .position(|line| line.trim().starts_with('['))
        .map(|rel| start_idx + 1 + rel)
        .unwrap_or(lines.len());

    let mut out_lines: Vec<String> = lines[..=start_idx].iter().map(|s| (*s).to_string()).collect();
    let mut existing_keys: BTreeMap<String, (String, String)> = BTreeMap::new();
    let mut extra_lines = Vec::new();

    for line in &lines[start_idx + 1..end_idx] {
        let trimmed = line.trim();
        if let Some((raw_key, raw_val)) = trimmed.split_once('=') {
            if let Some(key) = raw_key.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
                existing_keys.insert(
                    key.to_ascii_lowercase(),
                    (key.to_string(), raw_val.to_string()),
                );
                continue;
            }
        }
        if !trimmed.is_empty() {
            extra_lines.push((*line).to_string());
        }
    }

    for (key, raw_val) in entries {
        existing_keys.insert(
            key.to_ascii_lowercase(),
            ((*key).to_string(), (*raw_val).to_string()),
        );
    }

    for line in extra_lines {
        out_lines.push(line);
    }
    for (_, (orig_key, val)) in existing_keys {
        out_lines.push(format!("\"{orig_key}\"={val}"));
    }
    if end_idx < lines.len() {
        out_lines.push(String::new());
        out_lines.extend(lines[end_idx..].iter().map(|s| (*s).to_string()));
    }

    let mut out = out_lines.join("\n");
    out.push('\n');
    out
}

/// Detects how many of the 15 core font slots exist as non-empty regular files in `fonts_dir`.
pub fn count_present_core_fonts(fonts_dir: &Path) -> usize {
    CORE_FONT_SLOTS
        .iter()
        .filter(|slot| fonts_dir.join(slot.file_name).exists())
        .count()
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
        let dir = std::env::temp_dir().join(format!("sro_maxiguard_test_{nanos}_{label}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn parses_lsblk_and_prefers_nvme_disk() {
        let sample = "\
NAME=\"loop0\" VENDOR=\"\" MODEL=\"\" TRAN=\"\" SIZE=\"50M\" SERIAL=\"\"\n\
NAME=\"sda\" VENDOR=\"ATA\" MODEL=\"ST1000LM035-1RK172\" TRAN=\"sata\" SIZE=\"931.5G\" SERIAL=\"TESTSERIAL01\"\n\
NAME=\"nvme0n1\" VENDOR=\"\" MODEL=\"KINGSTON SNV2S1000G\" TRAN=\"nvme\" SIZE=\"931.5G\" SERIAL=\"0000111122223333\"\n";
        let disks = parse_lsblk_pairs(sample);
        assert_eq!(disks.len(), 2);
        let best = select_primary_disk(&disks).unwrap();
        assert_eq!(best.name, "nvme0n1");
        assert_eq!(best.vendor, "Kingston");
        assert_eq!(best.product, "SNV2S1000G");
        assert_eq!(best.bus_type, "nvme");
    }

    #[test]
    fn writes_storage_pnp_and_cleartype_idempotently() {
        let dir = create_temp_dir("pnp_ct");
        let sys_reg = dir.join("system.reg");
        let user_reg = dir.join("user.reg");
        let disk = HostDiskInfo {
            name: "nvme0n1".into(),
            vendor: "Kingston".into(),
            product: "SNV2S1000G".into(),
            model: "KINGSTON SNV2S1000G".into(),
            serial: "0000111122223333".into(),
            bus_type: "nvme".into(),
            size: "931.5G".into(),
        };

        assert!(apply_storage_pnp_to_system_reg(&sys_reg, &disk).unwrap());
        let text = fs::read_to_string(&sys_reg).unwrap();
        assert!(text.contains(DISK_CLASS_GUID));
        assert!(text.contains(DISK_INTERFACE_GUID));
        assert!(text.contains(CDROM_INTERFACE_GUID));
        assert!(text.contains("Disk&Ven_Kingston&Prod_SNV2S1000G"));
        assert!(text.contains("\"Linked\"=dword:00000001"));
        assert!(text.contains("\"HardwareID\"=str(7):"));
        assert!(!apply_storage_pnp_to_system_reg(&sys_reg, &disk).unwrap());

        assert!(apply_cleartype_to_user_reg(&user_reg).unwrap());
        let user = fs::read_to_string(&user_reg).unwrap();
        assert!(user.contains("\"FontSmoothing\"=\"2\""));
        assert!(user.contains("\"FontSmoothingType\"=dword:00000002"));
        assert!(user.contains("\"FontSmoothingGamma\"=dword:00000578"));
        assert!(!apply_cleartype_to_user_reg(&user_reg).unwrap());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn bridges_acpi_tables_and_caches_them() {
        let dir = create_temp_dir("acpi");
        let sysfs = dir.join("sysfs");
        let data_root = dir.join("data");
        fs::create_dir_all(&sysfs).unwrap();
        for name in REQUIRED_ACPI_TABLES {
            fs::write(sysfs.join(name), b"ACPIDATA").unwrap();
        }

        assert_eq!(
            bridge_acpi_tables(&data_root, &sysfs),
            AcpiBridgeStatus::Bridged(4)
        );
        assert_eq!(
            bridge_acpi_tables(&data_root, &sysfs),
            AcpiBridgeStatus::ReadyCached(4)
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn provisions_all_15_core_font_slots_as_real_files_and_registers_them() {
        let dir = create_temp_dir("core_fonts");
        let src = dir.join("host_fonts");
        let dst = dir.join("prefix_fonts");
        let sys_reg = dir.join("system.reg");
        fs::create_dir_all(&src).unwrap();
        for name in [
            "DejaVuSans.ttf",
            "DejaVuSans-Bold.ttf",
            "LiberationSans-Regular.ttf",
            "LiberationSans-Bold.ttf",
            "LiberationSerif-Regular.ttf",
            "LiberationSerif-Bold.ttf",
            "LiberationMono-Regular.ttf",
            "LiberationMono-Bold.ttf",
            "DejaVuSansMono.ttf",
            "DejaVuSerif.ttf",
            "NotoSans-Regular.ttf",
            "NotoSans-Bold.ttf",
        ] {
            fs::write(src.join(name), b"ttf-bytes").unwrap();
        }

        let copied = provision_core_fonts_from_roots(&dst, &[src]).unwrap();
        assert_eq!(copied, 15);
        assert_eq!(count_present_core_fonts(&dst), 15);
        assert!(is_regular_non_empty_file(&dst.join("arial.ttf")));
        assert!(is_regular_non_empty_file(&dst.join("segoeui.ttf")));

        assert!(apply_core_fonts_to_system_reg(&sys_reg, &dst).unwrap());
        let reg = fs::read_to_string(&sys_reg).unwrap();
        assert!(reg.contains("\"Arial (TrueType)\"=\"arial.ttf\""));
        assert!(reg.contains("\"Segoe UI (TrueType)\"=\"segoeui.ttf\""));
        assert!(reg.contains("\"Verdana (TrueType)\"=\"arial.ttf\""));
        assert!(reg.contains("\"Calibri (TrueType)\"=\"segoeui.ttf\""));
        assert!(reg.contains("\"Georgia (TrueType)\"=\"georgia.ttf\""));
        assert!(!apply_core_fonts_to_system_reg(&sys_reg, &dst).unwrap());

        let _ = fs::remove_dir_all(&dir);
    }
}
