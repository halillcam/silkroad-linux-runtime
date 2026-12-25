use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::detector::{detect_target, TargetKind};
use crate::pe::{
    read_bytes, read_u16_le, read_u32_le, rva_to_offset, SectionHeader, DOS_MAGIC, IMAGE_FILE_DLL,
    IMAGE_FILE_MACHINE_I386, MAX_SECTIONS, PE32_MAGIC, PE32_PLUS_MAGIC, PE_SIGNATURE,
};

const EXPORT_DATA_DIR_INDEX: usize = 0;
const IMPORT_DATA_DIR_INDEX: usize = 1;
const IMAGE_FILE_MACHINE_AMD64: u16 = 0x8664;
const MAX_IMPORT_DESCRIPTORS: usize = 256;
const MAX_THUNKS_PER_DLL: usize = 1024;
const MAX_EXPORTS: usize = 512;
const MAX_CSTRING_LEN: usize = 256;
const ENTROPY_SAMPLE_BYTES: usize = 64 * 1024;
const HIGH_ENTROPY_THRESHOLD: f64 = 7.2;
const INSTALLER_HEAD_SCAN_BYTES: usize = 512 * 1024;
const INSTALLER_TAIL_SCAN_BYTES: usize = 256 * 1024;

const ANTI_VM_API_PATTERNS: &[&str] = &[
    "getsystemfirmwaretable",
    "enumsystemfirmwaretables",
    "setupdigetclassdevs",
    "setupdienumdeviceinfo",
    "setupdigetdeviceregistryproperty",
    "deviceiocontrol",
    "ntquerysysteminformation",
];

const FONT_GDI_API_PATTERNS: &[&str] = &[
    "createfonta",
    "createfontw",
    "createfontindirecta",
    "createfontindirectw",
    "d3dxcreatefont",
];

const DX_VC_CHROMIUM_DLL_PATTERNS: &[&str] = &[
    "d3d9",
    "d3dx9_43",
    "d3dx9",
    "d3dcompiler_43",
    "d3dcompiler_47",
    "vcruntime140",
    "msvcp140",
    "webview2loader",
    "srchromium",
];

const KNOWN_GUARD_NAMES: &[(&str, &str)] = &[
    ("maxiguard", "MaxiGuard"),
    ("kguardedge", "KGuardEDGE"),
    ("kguard", "KGuard"),
    ("srguard", "SRGuard"),
    ("vsroguard", "vSROGuard"),
    ("sroguard", "SROGuard"),
    ("guard", "Guard"),
];

const SYSTEM_EXCLUDED_DLL_PREFIXES: &[&str] = &[
    "d3d",
    "dxgi",
    "vcruntime",
    "msvcp",
    "msvcr",
    "ucrtbase",
    "concrt",
    "vccorlib",
    "api-ms-win-",
    "gfxfilemanager",
    "webview2",
    "for_launcher",
    "for_replacer",
    "srchromium",
    "srwb",
    "discord_game_sdk",
    "dbghelp",
    "fmod",
    "bass",
    "vorbis",
    "zlib",
    "ijl15",
    "libcurl",
    "libeay",
    "ssleay",
    "icu",
    "qt",
];

const LAUNCHER_EXE_NAMES: &[&str] = &[
    "silkroad.exe",
    "launcher.exe",
    "patcher.exe",
    "updater.exe",
    "replacer.exe",
];

const HELPER_EXE_PREFIXES: &[&str] = &[
    "uninstall", "unins", "replacer", "crash", "report", "error", "vcredist", "dxsetup",
];

const BOT_MACRO_KEYWORDS: &[&str] = &["autologin", "macro", "phbot", "mbot", "sbot", "edxloader", "bot"];

/// Binary bitness parsed from PE headers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeArch {
    Pe32,
    Pe32Plus,
    Unknown,
}

impl PeArch {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pe32 => "PE32 x86",
            Self::Pe32Plus => "PE32+ x64",
            Self::Unknown => "Unknown",
        }
    }
}

/// Detected standalone Windows installer format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallerKind {
    Nsis,
    InnoSetup,
    Sfx7z,
    SfxWinRar,
    InstallShield,
    Msi,
}

impl InstallerKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Nsis => "NSIS",
            Self::InnoSetup => "InnoSetup",
            Self::Sfx7z => "7-Zip SFX",
            Self::SfxWinRar => "WinRAR SFX",
            Self::InstallShield => "InstallShield",
            Self::Msi => "MSI",
        }
    }
}

/// Detected binary packer, obfuscator, or structural anomaly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PackerKind {
    VmProtect,
    Themida,
    Upx,
    Enigma,
    AsPack,
    Mpress,
    HighEntropy { file: String, entropy_x100: u16 },
    UnnamedSections { file: String, count: usize },
    InjectedImportSection { file: String, section: String },
}

impl PackerKind {
    pub fn label(&self) -> String {
        match self {
            Self::VmProtect => "VMProtect".to_string(),
            Self::Themida => "Themida/WinLicense".to_string(),
    Self::Upx => "UPX".to_string(),
            Self::Enigma => "Enigma".to_string(),
            Self::AsPack => "ASPack".to_string(),
            Self::Mpress => "MPRESS".to_string(),
            Self::HighEntropy { file, entropy_x100 } => {
                format!("Packed({file}, H={:.2})", f64::from(*entropy_x100) / 100.0)
            }
            Self::UnnamedSections { file, count } => {
                format!("Obfuscated({file}, {count} unnamed sec)")
            }
            Self::InjectedImportSection { file, section } => {
                format!("Hooked({file}, {section})")
            }
        }
    }
}

/// Detected anti-cheat or custom server guard library.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuardFinding {
    pub name: String,
    pub file_name: String,
    pub is_rebranded: bool,
    pub reason: String,
}

/// Role classification for executables found inside a Silkroad folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExeRole {
    Client,
    Launcher,
    BotOrMacro,
    Installer,
    Helper,
    Unknown,
}

impl ExeRole {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Client => "Client",
            Self::Launcher => "Launcher",
            Self::BotOrMacro => "Bot/Macro",
            Self::Installer => "Setup",
            Self::Helper => "Helper",
            Self::Unknown => "App",
        }
    }
}

/// Executable discovered alongside the selected target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredExecutable {
    pub name: String,
    pub path: PathBuf,
    pub role: ExeRole,
}

/// Compact summary for one scanned PE module (`.exe` or `.dll`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleSummary {
    pub file_name: String,
    pub arch: PeArch,
    pub is_dll: bool,
    pub imported_dlls: Vec<String>,
    pub imported_apis: Vec<String>,
    pub exported_apis: Vec<String>,
    pub section_names: Vec<String>,
    pub unnamed_section_count: usize,
    pub max_entropy_x100: u16,
}

/// Compatibility features enabled automatically from static PE/DLL analysis.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CompatProfile {
    pub needs_anti_vm: bool,
    pub needs_core_fonts: bool,
    pub needs_cleartype: bool,
    pub needs_cp1254: bool,
    pub needs_dxvk_gpl: bool,
    pub needs_sync: bool,
    pub needs_dotnet48: bool,
    pub safe_full_compat: bool,
    pub recommended_overrides: Vec<String>,
}

/// Complete static 2-layer analysis output for an executable and its folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnalysisReport {
    pub target: PathBuf,
    pub target_name: String,
    pub arch: PeArch,
    pub scan_duration_ms: u64,
    pub has_pk2: bool,
    pub is_installer: bool,
    pub installer_kind: Option<InstallerKind>,
    pub guards: Vec<GuardFinding>,
    pub packers: Vec<PackerKind>,
    pub anti_vm_apis: Vec<String>,
    pub font_gdi_apis: Vec<String>,
    pub dx_vc_dlls: Vec<String>,
    pub max_section_entropy_x100: u16,
    pub profile: CompatProfile,
    pub executables: Vec<DiscoveredExecutable>,
    pub scanned_dll_count: usize,
}

impl AnalysisReport {
    /// Concise single-line guard summary suitable for the launcher notice panel.
    pub fn guard_summary(&self) -> String {
        if self.is_installer {
            return match self.installer_kind {
                Some(kind) => format!("Installer ({})", kind.as_str()),
                None => "Installer / Setup".to_string(),
            };
        }
        if self.guards.is_empty() {
            if self.profile.safe_full_compat {
                return "Packed/Unknown (Safe Profile)".to_string();
            }
            return "Standard vSRO / None detected".to_string();
        }
        self.guards
            .iter()
            .map(|g| g.file_name.as_str())
            .collect::<Vec<_>>()
            .join(" + ")
    }

    pub fn max_entropy(&self) -> f64 {
        f64::from(self.max_section_entropy_x100) / 100.0
    }
}

/// Missing DLL/runtime component extracted from Wine `loaddll` stderr logs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingComponent {
    pub dll_name: String,
    pub hint: Option<&'static str>,
}

/// Performs fast 2-layer static PE/DLL, guard, packer, and installer analysis on `target`.
pub fn analyze_target(target: &Path) -> AnalysisReport {
    let start = Instant::now();
    let target_name = target
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| target.display().to_string());

    let parent_dir = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));

    let mut has_pk2 = false;
    let mut sibling_dlls = Vec::new();
    let mut sibling_exes = Vec::new();

    if let Ok(entries) = fs::read_dir(parent_dir) {
        for entry in entries.flatten() {
            let is_file = match entry.file_type() {
                Ok(ft) if ft.is_file() => true,
                Ok(ft) if ft.is_symlink() => entry.path().is_file(),
                _ => false,
            };
            if !is_file {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            let lower = name.to_ascii_lowercase();
            let path = entry.path();
            if lower.ends_with(".pk2") {
                has_pk2 = true;
            } else if lower.ends_with(".dll") {
                sibling_dlls.push((name, path));
            } else if lower.ends_with(".exe") {
                sibling_exes.push((name, path));
            }
        }
    }

    sibling_dlls.sort_by_key(|a| a.0.to_ascii_lowercase());
    sibling_exes.sort_by_key(|a| a.0.to_ascii_lowercase());

    let mut target_arch = PeArch::Unknown;
    let mut anti_vm_set = BTreeSet::new();
    let mut font_set = BTreeSet::new();
    let mut dx_vc_set = BTreeSet::new();
    let mut overrides_set = BTreeSet::new();
    let mut guards = Vec::new();
    let mut packers = Vec::new();
    let mut max_entropy_x100: u16 = 0;
    let mut needs_dotnet48 = false;

    if let Some(target_mod) = inspect_pe_module(target) {
        target_arch = target_mod.arch;
        if detect_dotnet_wpf_signature(target, &target_mod.imported_dlls) {
            needs_dotnet48 = true;
        }
        collect_module_signals(
            &target_mod,
            false,
            &mut anti_vm_set,
            &mut font_set,
            &mut dx_vc_set,
            &mut overrides_set,
            &mut guards,
            &mut packers,
            &mut max_entropy_x100,
        );
    }

    let mut scanned_dll_count = 0usize;
    for (_, dll_path) in &sibling_dlls {
        if let Some(dll_mod) = inspect_pe_module(dll_path) {
            scanned_dll_count += 1;
            if !needs_dotnet48 && detect_dotnet_wpf_signature(dll_path, &dll_mod.imported_dlls) {
                needs_dotnet48 = true;
            }
            collect_module_signals(
                &dll_mod,
                true,
                &mut anti_vm_set,
                &mut font_set,
                &mut dx_vc_set,
                &mut overrides_set,
                &mut guards,
                &mut packers,
                &mut max_entropy_x100,
            );
        }
    }

    if !needs_dotnet48 && has_pk2 {
        for (_, exe_path) in &sibling_exes {
            if exe_path == target {
                continue;
            }
            if let Some(exe_mod) = inspect_pe_module(exe_path) {
                if detect_dotnet_wpf_signature(exe_path, &exe_mod.imported_dlls) {
                    needs_dotnet48 = true;
                    break;
                }
            }
        }
    }

    // Standalone installer detection: no .pk2 files in folder + installer binary/signature.
    let installer_kind = if !has_pk2 {
        detect_installer_signature(target)
    } else {
        None
    };
    let is_installer = installer_kind.is_some();

    let executables = sibling_exes
        .into_iter()
        .map(|(name, path)| {
            let role = classify_executable(&name, &path, has_pk2, is_installer, target);
            DiscoveredExecutable { name, path, role }
        })
        .collect();

    let has_packer = !packers.is_empty();
    let has_guard = !guards.is_empty();
    let needs_anti_vm = !anti_vm_set.is_empty() || has_guard || has_packer;
    let needs_core_fonts = !font_set.is_empty() || has_guard || has_pk2 || has_packer || needs_dotnet48;
    let safe_full_compat = has_packer;

    let profile = CompatProfile {
        needs_anti_vm,
        needs_core_fonts,
        needs_cleartype: needs_core_fonts,
        needs_cp1254: has_pk2 || needs_core_fonts || safe_full_compat,
        needs_dxvk_gpl: has_pk2
            || dx_vc_set.iter().any(|d| d.starts_with("d3d"))
            || safe_full_compat,
        needs_sync: has_pk2 || has_guard || safe_full_compat,
        needs_dotnet48,
        safe_full_compat,
        recommended_overrides: overrides_set.into_iter().collect(),
    };

    let scan_duration_ms = start.elapsed().as_millis() as u64;

    AnalysisReport {
        target: target.to_path_buf(),
        target_name,
        arch: target_arch,
        scan_duration_ms,
        has_pk2,
        is_installer,
        installer_kind,
        guards,
        packers,
        anti_vm_apis: anti_vm_set.into_iter().collect(),
        font_gdi_apis: font_set.into_iter().collect(),
        dx_vc_dlls: dx_vc_set.into_iter().collect(),
        max_section_entropy_x100: max_entropy_x100,
        profile,
        executables,
        scanned_dll_count,
    }
}

fn classify_executable(
    name: &str,
    path: &Path,
    has_pk2: bool,
    target_is_installer: bool,
    target: &Path,
) -> ExeRole {
    let lower = name.to_ascii_lowercase();
    if target_is_installer && path == target {
        return ExeRole::Installer;
    }
    if HELPER_EXE_PREFIXES.iter().any(|p| lower.starts_with(p)) {
        return ExeRole::Helper;
    }
    if LAUNCHER_EXE_NAMES.contains(&lower.as_str()) {
        return ExeRole::Launcher;
    }
    if BOT_MACRO_KEYWORDS.iter().any(|kw| lower.contains(kw))
        || detect_target(path).kind == TargetKind::SilkroadBot
    {
        return ExeRole::BotOrMacro;
    }
    if has_pk2 && (lower == "sro_client.exe" || lower.ends_with("client.exe")) {
        return ExeRole::Client;
    }
    if !has_pk2
        && (lower.contains("setup") || lower.contains("install"))
        && detect_installer_signature(path).is_some()
    {
        return ExeRole::Installer;
    }
    ExeRole::Unknown
}

#[allow(clippy::too_many_arguments)]
fn collect_module_signals(
    module: &ModuleSummary,
    scan_for_guard: bool,
    anti_vm_set: &mut BTreeSet<String>,
    font_set: &mut BTreeSet<String>,
    dx_vc_set: &mut BTreeSet<String>,
    overrides_set: &mut BTreeSet<String>,
    guards: &mut Vec<GuardFinding>,
    packers: &mut Vec<PackerKind>,
    max_entropy_x100: &mut u16,
) {
    *max_entropy_x100 = (*max_entropy_x100).max(module.max_entropy_x100);

    let mut module_anti_vm = false;
    for dll in &module.imported_dlls {
        let lower = dll.to_ascii_lowercase();
        let stem = lower.strip_suffix(".dll").unwrap_or(&lower);
        if DX_VC_CHROMIUM_DLL_PATTERNS
            .iter()
            .any(|pat| stem.starts_with(pat))
        {
            dx_vc_set.insert(dll.clone());
            overrides_set.insert(stem.to_string());
        }
    }

    for api in &module.imported_apis {
        let lower = api.to_ascii_lowercase();
        if ANTI_VM_API_PATTERNS.iter().any(|pat| lower.contains(pat)) {
            anti_vm_set.insert(api.clone());
            module_anti_vm = true;
        }
        if FONT_GDI_API_PATTERNS.iter().any(|pat| lower.contains(pat)) {
            font_set.insert(api.clone());
        }
    }

    let mut module_packed = false;
    for sec in &module.section_names {
        let lower = sec.to_ascii_lowercase();
        if lower.starts_with(".vmp") {
            push_unique_packer(packers, PackerKind::VmProtect);
            module_packed = true;
        } else if lower.contains("themida") || lower.contains("winlice") {
            push_unique_packer(packers, PackerKind::Themida);
            module_packed = true;
        } else if lower.starts_with("upx") {
            push_unique_packer(packers, PackerKind::Upx);
            module_packed = true;
        } else if lower.contains("enigma") {
            push_unique_packer(packers, PackerKind::Enigma);
            module_packed = true;
        } else if lower.starts_with(".aspack") || lower == ".adata" {
            push_unique_packer(packers, PackerKind::AsPack);
            module_packed = true;
        } else if lower.contains("mpress") {
            push_unique_packer(packers, PackerKind::Mpress);
            module_packed = true;
        } else if lower == ".newimp" {
            push_unique_packer(
                packers,
                PackerKind::InjectedImportSection {
                    file: module.file_name.clone(),
                    section: sec.clone(),
                },
            );
        }
    }

    if module.unnamed_section_count >= 3 {
        push_unique_packer(
            packers,
            PackerKind::UnnamedSections {
                file: module.file_name.clone(),
                count: module.unnamed_section_count,
            },
        );
        module_packed = true;
    }

    let threshold_x100 = (HIGH_ENTROPY_THRESHOLD * 100.0) as u16;
    if module.max_entropy_x100 >= threshold_x100 {
        push_unique_packer(
            packers,
            PackerKind::HighEntropy {
                file: module.file_name.clone(),
                entropy_x100: module.max_entropy_x100,
            },
        );
        module_packed = true;
    }

    if scan_for_guard && module.is_dll && module.arch == PeArch::Pe32 {
        let lower_name = module.file_name.to_ascii_lowercase();
        let stem = lower_name.strip_suffix(".dll").unwrap_or(&lower_name);
        if SYSTEM_EXCLUDED_DLL_PREFIXES
            .iter()
            .any(|prefix| stem.starts_with(prefix))
        {
            return;
        }

        if let Some((_, canonical)) = KNOWN_GUARD_NAMES
            .iter()
            .find(|(token, _)| lower_name.contains(token))
        {
            guards.push(GuardFinding {
                name: (*canonical).to_string(),
                file_name: module.file_name.clone(),
                is_rebranded: false,
                reason: if module_anti_vm {
                    "known guard + Anti-VM APIs".to_string()
                } else {
                    "known guard library signature".to_string()
                },
            });
        } else if module_anti_vm || (module_packed && !module.imported_dlls.is_empty()) {
            guards.push(GuardFinding {
                name: format!("Custom ({stem})"),
                file_name: module.file_name.clone(),
                is_rebranded: true,
                reason: match (module_anti_vm, module_packed) {
                    (true, true) => "rebranded PE32 DLL: Anti-VM APIs + packed sections".to_string(),
                    (true, false) => "rebranded PE32 DLL: Anti-VM/SetupAPI imports".to_string(),
                    _ => "rebranded PE32 DLL: packed/obfuscated sections".to_string(),
                },
            });
        }
    }
}

fn push_unique_packer(list: &mut Vec<PackerKind>, item: PackerKind) {
    if !list.contains(&item) {
        list.push(item);
    }
}

/// Parses PE headers, sections, imports, exports, and bounded section entropy for one binary.
pub fn inspect_pe_module(path: &Path) -> Option<ModuleSummary> {
    let mut file = File::open(path).ok()?;
    let file_len = file.metadata().ok()?.len();
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();

    let dos = read_bytes(&mut file, file_len, 0, 64)?;
    if &dos[0..2] != DOS_MAGIC {
        return None;
    }
    let e_lfanew = u64::from(read_u32_le(&dos, 0x3C)?);
    if e_lfanew < 64 {
        return None;
    }

    let sig = read_bytes(&mut file, file_len, e_lfanew, 4)?;
    if sig.as_slice() != PE_SIGNATURE {
        return None;
    }

    let coff = read_bytes(&mut file, file_len, e_lfanew.checked_add(4)?, 20)?;
    let machine = read_u16_le(&coff, 0)?;
    let num_sections = usize::from(read_u16_le(&coff, 2)?);
    let opt_size = usize::from(read_u16_le(&coff, 16)?);
    let characteristics = read_u16_le(&coff, 18)?;
    if num_sections == 0 || num_sections > MAX_SECTIONS || opt_size < 96 {
        return None;
    }

    let opt_off = e_lfanew.checked_add(24)?;
    let opt = read_bytes(&mut file, file_len, opt_off, opt_size.min(256))?;
    let magic = read_u16_le(&opt, 0)?;
    let (arch, is_pe64, rva_count_off, data_dir_off) = match (magic, machine) {
        (PE32_MAGIC, IMAGE_FILE_MACHINE_I386) => (PeArch::Pe32, false, 92usize, 96usize),
        (PE32_PLUS_MAGIC, IMAGE_FILE_MACHINE_AMD64) => (PeArch::Pe32Plus, true, 108usize, 112usize),
        (PE32_MAGIC, _) => (PeArch::Pe32, false, 92usize, 96usize),
        (PE32_PLUS_MAGIC, _) => (PeArch::Pe32Plus, true, 108usize, 112usize),
        _ => return None,
    };

    let num_dirs = read_u32_le(&opt, rva_count_off).unwrap_or(0) as usize;
    let export_dir = read_data_dir(&opt, num_dirs, data_dir_off, EXPORT_DATA_DIR_INDEX);
    let import_dir = read_data_dir(&opt, num_dirs, data_dir_off, IMPORT_DATA_DIR_INDEX);

    let sec_table_off = opt_off.checked_add(opt_size as u64)?;
    let sec_bytes = read_bytes(&mut file, file_len, sec_table_off, num_sections * 40)?;
    let mut sections = Vec::with_capacity(num_sections);
    let mut section_names = Vec::with_capacity(num_sections);
    let mut unnamed_section_count = 0usize;
    let mut max_entropy_x100: u16 = 0;

    for i in 0..num_sections {
        let base = i * 40;
        let mut name = [0u8; 8];
        name.copy_from_slice(&sec_bytes[base..base + 8]);
        let sec = SectionHeader {
            name,
            virtual_size: read_u32_le(&sec_bytes, base + 8)?,
            virtual_address: read_u32_le(&sec_bytes, base + 12)?,
            size_of_raw_data: read_u32_le(&sec_bytes, base + 16)?,
            pointer_to_raw_data: read_u32_le(&sec_bytes, base + 20)?,
        };
        let label = sec.name_str();
        if label.trim().is_empty() {
            unnamed_section_count += 1;
        }
        section_names.push(label);

        if sec.size_of_raw_data >= 1024 && sec.pointer_to_raw_data > 0 {
            let ent = sample_section_entropy(&mut file, file_len, &sec);
            let ent_x100 = (ent * 100.0).round().clamp(0.0, 800.0) as u16;
            max_entropy_x100 = max_entropy_x100.max(ent_x100);
        }
        sections.push(sec);
    }

    let (imported_dlls, imported_apis) = match import_dir {
        Some((rva, _)) => read_import_table(&mut file, file_len, &sections, rva, is_pe64),
        None => (Vec::new(), Vec::new()),
    };

    let exported_apis = match export_dir {
        Some((rva, _)) => read_export_table(&mut file, file_len, &sections, rva),
        None => Vec::new(),
    };

    Some(ModuleSummary {
        file_name,
        arch,
        is_dll: (characteristics & IMAGE_FILE_DLL) != 0,
        imported_dlls,
        imported_apis,
        exported_apis,
        section_names,
        unnamed_section_count,
        max_entropy_x100,
    })
}

fn read_data_dir(
    opt: &[u8],
    num_dirs: usize,
    data_dir_off: usize,
    index: usize,
) -> Option<(u32, u32)> {
    if index >= num_dirs {
        return None;
    }
    let off = data_dir_off.checked_add(index * 8)?;
    let rva = read_u32_le(opt, off)?;
    let size = read_u32_le(opt, off + 4)?;
    (rva != 0 && size != 0).then_some((rva, size))
}

const DOTNET_WPF_SCAN_WINDOW: u64 = 4 * 1024 * 1024;

const DOTNET_WPF_SIGNATURES: &[&[u8]] = &[
    b".NETFramework,Version=v4.",
    b"PresentationFramework",
    b"SRO.PK2API",
    b"TheArtOfDev.HtmlRenderer.WPF",
];

/// Detects `.NET Framework 4.x / WPF` executables or assemblies that require native `dotnet48`
/// instead of Wine Mono.
fn detect_dotnet_wpf_signature(path: &Path, imported_dlls: &[String]) -> bool {
    let imports_mscoree = imported_dlls
        .iter()
        .any(|dll| dll.eq_ignore_ascii_case("mscoree.dll"));
    if !imports_mscoree {
        return false;
    }

    let Ok(mut file) = File::open(path) else {
        return false;
    };
    let Ok(meta) = file.metadata() else {
        return false;
    };
    let len = meta.len();
    if len == 0 {
        return false;
    }

    let head_len = len.min(DOTNET_WPF_SCAN_WINDOW) as usize;
    if let Some(head) = read_bytes(&mut file, len, 0, head_len) {
        if DOTNET_WPF_SIGNATURES
            .iter()
            .any(|sig| head.windows(sig.len()).any(|w| w == *sig))
        {
            return true;
        }
    }

    if len > DOTNET_WPF_SCAN_WINDOW {
        let tail_len = (len - DOTNET_WPF_SCAN_WINDOW).min(DOTNET_WPF_SCAN_WINDOW) as usize;
        let tail_off = len - tail_len as u64;
        if let Some(tail) = read_bytes(&mut file, len, tail_off, tail_len) {
            if DOTNET_WPF_SIGNATURES
                .iter()
                .any(|sig| tail.windows(sig.len()).any(|w| w == *sig))
            {
                return true;
            }
        }
    }

    false
}

fn read_import_table(
    file: &mut File,
    file_len: u64,
    sections: &[SectionHeader],
    import_rva: u32,
    is_pe64: bool,
) -> (Vec<String>, Vec<String>) {
    let Some(mut desc_off) = rva_to_offset(sections, import_rva) else {
        return (Vec::new(), Vec::new());
    };

    let mut dlls = Vec::new();
    let mut apis = Vec::new();
    let entry_size = if is_pe64 { 8u64 } else { 4u64 };

    for _ in 0..MAX_IMPORT_DESCRIPTORS {
        let Some(desc) = read_bytes(file, file_len, desc_off, 20) else {
            break;
        };
        let orig_first_thunk = read_u32_le(&desc, 0).unwrap_or(0);
        let name_rva = read_u32_le(&desc, 12).unwrap_or(0);
        let first_thunk = read_u32_le(&desc, 16).unwrap_or(0);
        if orig_first_thunk == 0 && name_rva == 0 && first_thunk == 0 {
            break;
        }
        desc_off = desc_off.saturating_add(20);

        if let Some(name_off) = rva_to_offset(sections, name_rva) {
            if let Some(dll_name) = read_cstring(file, file_len, name_off, MAX_CSTRING_LEN) {
                dlls.push(dll_name);
            }
        }

        let thunk_rva = if orig_first_thunk != 0 {
            orig_first_thunk
        } else {
            first_thunk
        };
        let Some(mut thunk_off) = rva_to_offset(sections, thunk_rva) else {
            continue;
        };
        for _ in 0..MAX_THUNKS_PER_DLL {
            let Some(raw) = read_bytes(file, file_len, thunk_off, entry_size as usize) else {
                break;
            };
            thunk_off = thunk_off.saturating_add(entry_size);
            let name_hint_rva = if is_pe64 {
                let val = u64::from_le_bytes(raw[0..8].try_into().unwrap());
                if val == 0 {
                    break;
                }
                if (val & (1u64 << 63)) != 0 {
                    continue;
                }
                val as u32
            } else {
                let val = u32::from_le_bytes(raw[0..4].try_into().unwrap());
                if val == 0 {
                    break;
                }
                if (val & 0x8000_0000) != 0 {
                    continue;
                }
                val
            };

            if let Some(hint_off) = rva_to_offset(sections, name_hint_rva) {
                if let Some(func) =
                    read_cstring(file, file_len, hint_off.saturating_add(2), MAX_CSTRING_LEN)
                {
                    if !func.is_empty() {
                        apis.push(func);
                    }
                }
            }
        }
    }

    (dlls, apis)
}

fn read_export_table(
    file: &mut File,
    file_len: u64,
    sections: &[SectionHeader],
    export_rva: u32,
) -> Vec<String> {
    let Some(dir_off) = rva_to_offset(sections, export_rva) else {
        return Vec::new();
    };
    let Some(dir) = read_bytes(file, file_len, dir_off, 40) else {
        return Vec::new();
    };
    let num_names = read_u32_le(&dir, 24).unwrap_or(0) as usize;
    let names_rva = read_u32_le(&dir, 32).unwrap_or(0);
    if num_names == 0 || names_rva == 0 {
        return Vec::new();
    }
    let Some(names_off) = rva_to_offset(sections, names_rva) else {
        return Vec::new();
    };
    let count = num_names.min(MAX_EXPORTS);
    let Some(raw_ptrs) = read_bytes(file, file_len, names_off, count * 4) else {
        return Vec::new();
    };

    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        if let Some(rva) = read_u32_le(&raw_ptrs, i * 4) {
            if let Some(off) = rva_to_offset(sections, rva) {
                if let Some(name) = read_cstring(file, file_len, off, MAX_CSTRING_LEN) {
                    if !name.is_empty() {
                        out.push(name);
                    }
                }
            }
        }
    }
    out
}

fn read_cstring(file: &mut File, file_len: u64, offset: u64, max_len: usize) -> Option<String> {
    if offset >= file_len {
        return None;
    }
    let avail = (file_len - offset).min(max_len as u64) as usize;
    let buf = read_bytes(file, file_len, offset, avail)?;
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    let slice = &buf[..end];
    if slice.is_empty() || !slice.iter().all(|&b| (0x20..=0x7e).contains(&b)) {
        return None;
    }
    Some(String::from_utf8_lossy(slice).into_owned())
}

fn sample_section_entropy(file: &mut File, file_len: u64, sec: &SectionHeader) -> f64 {
    let start = u64::from(sec.pointer_to_raw_data);
    let raw_len = u64::from(sec.size_of_raw_data);
    if start >= file_len || raw_len == 0 {
        return 0.0;
    }
    let clamped_len = raw_len.min(file_len - start);
    let sample_len = clamped_len.min(ENTROPY_SAMPLE_BYTES as u64) as usize;
    let mut counts = [0u64; 256];
    let mut total = 0u64;

    if clamped_len <= ENTROPY_SAMPLE_BYTES as u64 {
        if let Some(buf) = read_bytes(file, file_len, start, sample_len) {
            for &b in &buf {
                counts[usize::from(b)] += 1;
            }
            total = buf.len() as u64;
        }
    } else {
        // Sample 4 evenly distributed 16 KiB windows across large packed sections.
        let chunk = 16 * 1024usize;
        let span = clamped_len.saturating_sub(chunk as u64);
        for i in 0..4u64 {
            let off = start + (span * i) / 3;
            if let Some(buf) = read_bytes(file, file_len, off, chunk) {
                for &b in &buf {
                    counts[usize::from(b)] += 1;
                }
                total += buf.len() as u64;
            }
        }
    }

    shannon_entropy(&counts, total)
}

/// Computes Shannon entropy in bits per byte (`0.0..=8.0`).
pub fn shannon_entropy(counts: &[u64; 256], total: u64) -> f64 {
    if total == 0 {
        return 0.0;
    }
    let t = total as f64;
    let mut entropy = 0.0f64;
    for &c in counts {
        if c > 0 {
            let p = (c as f64) / t;
            entropy -= p * p.log2();
        }
    }
    entropy
}

/// Detects standalone Windows installer signatures (NSIS, InnoSetup, 7z/WinRAR SFX, InstallShield, MSI).
pub fn detect_installer_signature(path: &Path) -> Option<InstallerKind> {
    if path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("msi"))
    {
        return Some(InstallerKind::Msi);
    }

    let mut file = File::open(path).ok()?;
    let file_len = file.metadata().ok()?.len();
    let head_len = file_len.min(INSTALLER_HEAD_SCAN_BYTES as u64) as usize;
    let mut head = vec![0u8; head_len];
    file.read_exact(&mut head).ok()?;

    if let Some(kind) = match_installer_bytes(&head) {
        return Some(kind);
    }

    if file_len > head_len as u64 {
        let tail_len = file_len
            .saturating_sub(head_len as u64)
            .min(INSTALLER_TAIL_SCAN_BYTES as u64) as usize;
        if tail_len > 0 && file.seek(SeekFrom::Start(file_len - tail_len as u64)).is_ok() {
            let mut tail = vec![0u8; tail_len];
            if file.read_exact(&mut tail).is_ok() {
                if let Some(kind) = match_installer_bytes(&tail) {
                    return Some(kind);
                }
            }
        }
    }

    None
}

/// Pure byte matcher for common Windows installer/SFX magic strings.
pub fn match_installer_bytes(data: &[u8]) -> Option<InstallerKind> {
    if contains_bytes(data, b"NullsoftInst") || contains_bytes(data, b"Nullsoft.NSIS") {
        return Some(InstallerKind::Nsis);
    }
    if contains_bytes(data, b"Inno Setup Setup Data")
        || contains_bytes(data, b"Inno Setup Messages")
    {
        return Some(InstallerKind::InnoSetup);
    }
    if contains_bytes(data, b"7z\xBC\xAF\x27\x1C") || contains_bytes(data, b"7-Zip Self-Extract") {
        return Some(InstallerKind::Sfx7z);
    }
    if contains_bytes(data, b"Rar!\x1A\x07") || contains_bytes(data, b"WinRAR SFX") {
        return Some(InstallerKind::SfxWinRar);
    }
    if contains_bytes(data, b"InstallShield") {
        return Some(InstallerKind::InstallShield);
    }
    None
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

/// Layer 2 runtime diagnostic: extracts missing DLLs and fix hints from Wine stderr/`loaddll` logs.
pub fn parse_wine_loaddll_errors(log_text: &str) -> Vec<MissingComponent> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();

    for line in log_text.lines() {
        let lower = line.to_ascii_lowercase();
        let candidate = if let Some(idx) = lower.find("library ") {
            let rest = &line[idx + "library ".len()..];
            if lower.contains("not found") || lower.contains("failed") || lower.contains("needed by")
            {
                extract_dll_token(rest)
            } else {
                None
            }
        } else if lower.contains("failed to load") && lower.contains(".dll") {
            let idx = lower.find("failed to load").unwrap_or(0) + "failed to load".len();
            extract_dll_token(&line[idx..])
        } else if lower.contains("cannot find") && lower.contains(".dll") {
            let idx = lower.find("cannot find").unwrap_or(0) + "cannot find".len();
            extract_dll_token(&line[idx..])
        } else {
            None
        };

        if let Some(dll) = candidate {
            let key = dll.to_ascii_lowercase();
            if seen.insert(key.clone()) {
                out.push(MissingComponent {
                    dll_name: dll,
                    hint: dll_remediation_hint(&key),
                });
            }
        }
    }

    out
}

fn extract_dll_token(raw: &str) -> Option<String> {
    for token in raw.split(|c: char| {
        c.is_whitespace() || matches!(c, '"' | '\'' | '(' | ')' | ',' | ';' | ':')
    }) {
        let trimmed = token.trim_matches(|c: char| matches!(c, '\\' | '/'));
        let file_part = trimmed.rsplit(['\\', '/']).next().unwrap_or(trimmed);
        if file_part.len() > 4 && file_part.to_ascii_lowercase().ends_with(".dll") {
            return Some(file_part.to_string());
        }
    }
    None
}

fn dll_remediation_hint(dll_lower: &str) -> Option<&'static str> {
    if dll_lower.starts_with("d3dx9_") || dll_lower.starts_with("d3dcompiler_") {
        Some("Install d3dx9_43 / native override (d3dx9_43=n,b)")
    } else if dll_lower.starts_with("vcruntime140") || dll_lower.starts_with("msvcp140") {
        Some("Install VC++ 2015-2022 runtime (vcrun2022)")
    } else if dll_lower.contains("webview2") {
        Some("Provide WebView2Loader.dll override (webview2loader=n,b)")
    } else if dll_lower == "d3d9.dll" || dll_lower == "dxgi.dll" {
        Some("Ensure DXVK bundle is installed (`sro-runtime --install-dxvk`)")
    } else if dll_lower.starts_with("mfc") {
        Some("Install matching MFC runtime (winetricks mfc140/mfc42)")
    } else if dll_lower == "mscoree.dll" {
        Some("Install Wine Mono or .NET runtime")
    } else {
        None
    }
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
        let dir = std::env::temp_dir().join(format!("sro_analyzer_test_{nanos}_{label}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn build_pe32_with_imports(
        is_dll: bool,
        section_name: &[u8; 8],
        imports: &[(&str, &[&str])],
        payload: &[u8],
    ) -> Vec<u8> {
        let sec_va: u32 = 0x1000;
        let sec_file_off: usize = 0x200;
        let mut rdata = Vec::new();

        let desc_table_len = (imports.len() + 1) * 20;
        rdata.resize(desc_table_len, 0);

        for (i, (dll_name, funcs)) in imports.iter().enumerate() {
            let name_rva = sec_va + rdata.len() as u32;
            rdata.extend_from_slice(dll_name.as_bytes());
            rdata.push(0);
            while !rdata.len().is_multiple_of(4) {
                rdata.push(0);
            }

            let thunk_rva = sec_va + rdata.len() as u32;
            let thunk_pos = rdata.len();
            rdata.resize(thunk_pos + (funcs.len() + 1) * 4, 0);

            for (j, func) in funcs.iter().enumerate() {
                let hint_rva = sec_va + rdata.len() as u32;
                rdata.extend_from_slice(&[0u8, 0u8]); // hint
                rdata.extend_from_slice(func.as_bytes());
                rdata.push(0);
                while !rdata.len().is_multiple_of(2) {
                    rdata.push(0);
                }
                rdata[thunk_pos + j * 4..thunk_pos + j * 4 + 4]
                    .copy_from_slice(&hint_rva.to_le_bytes());
            }

            let desc = i * 20;
            rdata[desc..desc + 4].copy_from_slice(&thunk_rva.to_le_bytes());
            rdata[desc + 12..desc + 16].copy_from_slice(&name_rva.to_le_bytes());
            rdata[desc + 16..desc + 20].copy_from_slice(&thunk_rva.to_le_bytes());
        }

        let import_size = rdata.len() as u32;
        rdata.extend_from_slice(payload);

        let mut pe = vec![0u8; sec_file_off + rdata.len()];
        pe[0..2].copy_from_slice(DOS_MAGIC);
        pe[0x3C..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        let pe_off = 0x80usize;
        pe[pe_off..pe_off + 4].copy_from_slice(PE_SIGNATURE);
        pe[pe_off + 4..pe_off + 6].copy_from_slice(&IMAGE_FILE_MACHINE_I386.to_le_bytes());
        pe[pe_off + 6..pe_off + 8].copy_from_slice(&1u16.to_le_bytes());
        pe[pe_off + 20..pe_off + 22].copy_from_slice(&224u16.to_le_bytes());
        let chars: u16 = if is_dll { IMAGE_FILE_DLL | 0x0002 } else { 0x0002 };
        pe[pe_off + 22..pe_off + 24].copy_from_slice(&chars.to_le_bytes());

        let opt = pe_off + 24;
        pe[opt..opt + 2].copy_from_slice(&PE32_MAGIC.to_le_bytes());
        pe[opt + 92..opt + 96].copy_from_slice(&16u32.to_le_bytes());
        pe[opt + 104..opt + 108].copy_from_slice(&sec_va.to_le_bytes());
        pe[opt + 108..opt + 112].copy_from_slice(&import_size.to_le_bytes());

        let sec = opt + 224;
        pe[sec..sec + 8].copy_from_slice(section_name);
        pe[sec + 8..sec + 12].copy_from_slice(&(rdata.len() as u32).to_le_bytes());
        pe[sec + 12..sec + 16].copy_from_slice(&sec_va.to_le_bytes());
        pe[sec + 16..sec + 20].copy_from_slice(&(rdata.len() as u32).to_le_bytes());
        pe[sec + 20..sec + 24].copy_from_slice(&(sec_file_off as u32).to_le_bytes());

        pe[sec_file_off..sec_file_off + rdata.len()].copy_from_slice(&rdata);
        pe
    }

    #[test]
    fn detects_rebranded_guard_antivm_fonts_and_packers() {
        let dir = create_temp_dir("rebranded_guard");
        fs::write(dir.join("Media.pk2"), b"pk2").unwrap();
        let client = dir.join("GoldenClient.exe");
        let launcher = dir.join("Silkroad.exe");
        let bot = dir.join("GoldenAutoLogin.exe");
        let custom_dll = dir.join("GoldenLib.dll");

        let client_bytes = build_pe32_with_imports(
            false,
            b".text\0\0\0",
            &[
                ("d3d9.dll", &["Direct3DCreate9"]),
                ("GDI32.dll", &["CreateFontIndirectA"]),
            ],
            b"",
        );
        // Pseudo-random high-entropy payload simulating VMProtect packing.
        let mut state: u32 = 0x1234_5678;
        let packed_payload: Vec<u8> = (0..4096)
            .map(|_| {
                state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                (state >> 24) as u8
            })
            .collect();
        let dll_bytes = build_pe32_with_imports(
            true,
            b".vmp0\0\0\0",
            &[
                ("SETUPAPI.dll", &["SetupDiGetDeviceRegistryPropertyW"]),
                ("d3dx9_43.dll", &["D3DXCreateFontA"]),
                ("WebView2Loader.dll", &["CreateCoreWebView2Environment"]),
                ("KERNEL32.dll", &["GetSystemFirmwareTable"]),
            ],
            &packed_payload,
        );

        fs::write(&client, client_bytes).unwrap();
        fs::write(&launcher, b"stub").unwrap();
        fs::write(&bot, b"stub").unwrap();
        fs::write(&custom_dll, dll_bytes).unwrap();

        let report = analyze_target(&client);
        assert!(report.has_pk2);
        assert!(!report.is_installer);
        assert_eq!(report.arch, PeArch::Pe32);
        assert_eq!(report.scanned_dll_count, 1);
        assert!(report.guards.iter().any(|g| g.file_name == "GoldenLib.dll" && g.is_rebranded));
        assert!(report.profile.needs_anti_vm);
        assert!(report.profile.needs_core_fonts);
        assert!(report.profile.needs_cleartype);
        assert!(report.profile.needs_cp1254);
        assert!(report.profile.needs_dxvk_gpl);
        assert!(report.profile.safe_full_compat);
        assert!(report.packers.contains(&PackerKind::VmProtect));
        assert!(report.max_entropy() > 7.2);
        assert!(report.executables.iter().any(|e| e.role == ExeRole::Client));
        assert!(report.executables.iter().any(|e| e.role == ExeRole::Launcher));
        assert!(report.executables.iter().any(|e| e.role == ExeRole::BotOrMacro));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn detects_standalone_installers_only_without_pk2() {
        let dir = create_temp_dir("installer");
        let nsis = dir.join("ExSRO_Setup.exe");
        let mut bytes = vec![0u8; 256];
        bytes[100..112].copy_from_slice(b"NullsoftInst");
        fs::write(&nsis, bytes).unwrap();

        let report = analyze_target(&nsis);
        assert!(report.is_installer);
        assert_eq!(report.installer_kind, Some(InstallerKind::Nsis));

        assert_eq!(
            match_installer_bytes(b"xxInno Setup Setup Data (6.2.0)"),
            Some(InstallerKind::InnoSetup)
        );
        assert_eq!(
            match_installer_bytes(b"hdr7z\xBC\xAF\x27\x1Ctail"),
            Some(InstallerKind::Sfx7z)
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_wine_loaddll_missing_dll_errors() {
        let log = "\
0024:err:module:import_dll Library d3dx9_43.dll (which is needed by L\"Z:\\\\game.exe\") not found\n\
0024:err:module:import_dll Library VCRUNTIME140_1.dll not found\n\
0024:err:module:load_dll failed to load C:\\\\game\\\\WebView2Loader.dll\n\
0024:err:module:import_dll Library d3dx9_43.dll not found\n";
        let missing = parse_wine_loaddll_errors(log);
        assert_eq!(missing.len(), 3);
        assert_eq!(missing[0].dll_name, "d3dx9_43.dll");
        assert!(missing[0].hint.unwrap().contains("d3dx9_43"));
        assert_eq!(missing[1].dll_name, "VCRUNTIME140_1.dll");
        assert!(missing[1].hint.unwrap().contains("vcrun2022"));
        assert_eq!(missing[2].dll_name, "WebView2Loader.dll");
    }

    #[test]
    fn detects_dotnet48_wpf_launcher_and_leaves_native_clients_untouched() {
        let dir = create_temp_dir("dotnet_wpf");
        fs::write(dir.join("Media.pk2"), b"pk2").unwrap();

        let wpf_bytes = build_pe32_with_imports(
            false,
            b".text\0\0\0",
            &[("mscoree.dll", &["_CorExeMain"])],
            b"\0.NETFramework,Version=v4.7.2\0PresentationFramework\0",
        );
        let wpf_exe = dir.join("Silkroad.exe");
        fs::write(&wpf_exe, &wpf_bytes).unwrap();

        let report = analyze_target(&wpf_exe);
        assert!(report.profile.needs_dotnet48);
        assert!(report.profile.needs_core_fonts);

        let native_dir = create_temp_dir("native_only");
        fs::write(native_dir.join("Media.pk2"), b"pk2").unwrap();
        let native_exe = native_dir.join("sro_client.exe");
        fs::write(
            &native_exe,
            build_pe32_with_imports(
                false,
                b".text\0\0\0",
                &[("d3d9.dll", &["Direct3DCreate9"])],
                b"native",
            ),
        )
        .unwrap();
        let native_report = analyze_target(&native_exe);
        assert!(!native_report.profile.needs_dotnet48);

        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&native_dir);
    }
}
