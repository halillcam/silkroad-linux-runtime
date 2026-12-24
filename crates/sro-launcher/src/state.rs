use std::path::PathBuf;

use sro_core::{AnalysisReport, ExeRole, LaunchMode, LauncherConfig};
use sro_runtime::maxiguard::{AcpiBridgeStatus, HostDiskInfo};

use crate::service::EnvSnapshot;

pub const WIN_WIDTH: u32 = 758;
pub const WIN_HEIGHT: u32 = 473;
pub const DEVELOPER_NAME: &str = "DeveloperNatanz";
pub const GITHUB_REPO_URL: &str = "https://github.com/halillcam/silkroad-linux-runtime";
pub const APP_VERSION_LABEL: &str = env!("CARGO_PKG_VERSION");
pub const RESOLUTIONS: &[&str] = &["Auto", "1920x1080", "1600x900", "1366x768", "1280x720", "1024x768"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, w: u32, h: u32) -> Self {
        Self { x, y, w, h }
    }

    pub fn contains(self, px: i32, py: i32) -> bool {
        px >= self.x
            && px < self.x + self.w as i32
            && py >= self.y
            && py < self.y + self.h as i32
    }
}

/// 1:1 coordinate layout derived from `JellyBitz/SilkroadLauncher` `MainWindow.xaml` (758x473).
pub mod layout {
    use super::Rect;

    pub const HEADER_DRAG: Rect = Rect::new(0, 0, 505, 48);
    pub const REPO_LINK: Rect = Rect::new(505, 8, 242, 34);

    pub const DIVISIONS_BOX: Rect = Rect::new(12, 268, 274, 121);
    pub const DIVISIONS_LIST: Rect = Rect::new(14, 290, 270, 97);
    pub const DIVISION_ROW_H: i32 = 22;

    pub const NOTICE_STATUS_BAR: Rect = Rect::new(413, 74, 336, 20);
    pub const NOTICE_ARTICLE: Rect = Rect::new(415, 138, 334, 256);
    pub const SCROLL_TRACK: Rect = Rect::new(731, 138, 18, 256);
    pub const SCROLL_UP: Rect = Rect::new(732, 139, 16, 16);
    pub const SCROLL_DOWN: Rect = Rect::new(732, 377, 16, 16);

    // Simplified bottom bar: Option | Select .EXE | Selected Server box | Exit | Start
    pub const BTN_OPTION: Rect = Rect::new(6, 403, 122, 24);
    pub const BTN_SELECT_EXE: Rect = Rect::new(134, 403, 128, 24);
    pub const SELECTED_EXE_BOX: Rect = Rect::new(268, 403, 129, 24);
    pub const BTN_EXIT: Rect = Rect::new(403, 403, 163, 24);
    pub const BTN_START: Rect = Rect::new(585, 400, 167, 30);

    pub const UPDATE_BAR_AREA: Rect = Rect::new(0, 433, 758, 40);
    pub const BAR_TOP_X: i32 = 8;
    pub const BAR_TOP_Y: i32 = 439;
    pub const BAR_BOT_X: i32 = 8;
    pub const BAR_BOT_Y: i32 = 456;
    pub const BAR_W: u32 = 742;
    pub const BAR_H: u32 = 11;

    // Settings panel inside NOTICE_ARTICLE (415..749, 138..394).
    pub const OPT_RES_BOX: Rect = Rect::new(428, 196, 132, 20);
    pub const OPT_RUNNER_BOX: Rect = Rect::new(586, 196, 132, 20);
    pub const OPT_MODE_BOX: Rect = Rect::new(428, 244, 132, 20);
    pub const OPT_KBD_BOX: Rect = Rect::new(586, 244, 132, 20);
    pub const OPT_DXVK_CHECK: Rect = Rect::new(428, 290, 20, 20);
    pub const OPT_SAVE: Rect = Rect::new(664, 344, 56, 29);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HitTarget {
    HeaderDrag,
    RepoLink,
    OptionBtn,
    SelectExeBtn,
    SelectedExeBox,
    ExitBtn,
    StartBtn,
    ScrollUp,
    ScrollDown,
    DivisionRow(usize),
    OptResolution,
    OptRunner,
    OptLaunchMode,
    OptTurkishKbd,
    OptDxvkToggle,
    OptSave,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoticeLine {
    pub text: String,
    pub color: u32,
    pub bold: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkerEvent {
    Progress { percent: u8, message: String },
    GameLaunched,
    Failed(String),
}

pub struct LauncherState {
    pub config: LauncherConfig,
    pub config_path: Option<PathBuf>,
    pub selected_exe: Option<PathBuf>,
    pub analysis: Option<AnalysisReport>,
    pub gpu_summary: String,
    pub sync_summary: String,
    pub disk_info: Option<HostDiskInfo>,
    pub acpi_status: AcpiBridgeStatus,
    pub fonts_count: usize,
    pub runners: Vec<String>,
    pub notice_scroll: usize,
    pub viewing_options: bool,
    pub is_updating: bool,
    pub progress_pct: u8,
    pub progress_msg: String,
    pub last_error: Option<String>,
    pub hover: Option<HitTarget>,
    pub pressed: Option<HitTarget>,
    pub should_quit: bool,
}

impl LauncherState {
    pub fn from_env_snapshot(env: EnvSnapshot) -> Self {
        Self {
            config: env.config,
            config_path: env.config_path,
            selected_exe: None,
            analysis: None,
            gpu_summary: env.gpu_summary,
            sync_summary: env.sync_summary,
            disk_info: env.disk_info,
            acpi_status: env.acpi_status,
            fonts_count: env.fonts_count,
            runners: env.runners,
            notice_scroll: 0,
            viewing_options: false,
            is_updating: false,
            progress_pct: 0,
            progress_msg: String::new(),
            last_error: None,
            hover: None,
            pressed: None,
            should_quit: false,
        }
    }

    pub fn set_target(&mut self, exe: PathBuf, analysis: AnalysisReport) {
        self.selected_exe = Some(exe.clone());
        self.config.last_exe = Some(exe);
        self.analysis = Some(analysis);
        self.notice_scroll = 0;
        self.last_error = None;
    }

    pub fn division_entries(&self) -> Vec<(String, PathBuf, ExeRole)> {
        let Some(report) = &self.analysis else {
            return Vec::new();
        };
        report
            .executables
            .iter()
            .filter(|e| e.role != ExeRole::Helper)
            .map(|e| (e.name.clone(), e.path.clone(), e.role))
            .collect()
    }

    pub fn has_many_divisions(&self) -> bool {
        self.division_entries().len() > 1 && !self.is_updating
    }

    /// Derives the Silkroad server display name from the selected executable's parent directory.
    pub fn server_name(&self) -> Option<String> {
        let exe = self.selected_exe.as_ref()?;
        let dir = exe.parent()?;
        let name = dir.file_name()?.to_string_lossy().trim().to_string();
        if name.is_empty() || name == "." || name == "/" {
            None
        } else {
            Some(name)
        }
    }

    pub fn exe_slot_label(&self) -> String {
        if let Some(server) = self.server_name() {
            return server;
        }
        match &self.selected_exe {
            Some(p) => p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "Select .EXE".to_string()),
            None => "Not selected".to_string(),
        }
    }

    pub fn status_bar_text(&self) -> String {
        if let Some(err) = &self.last_error {
            return format!("[Error] {err}");
        }
        if self.is_updating {
            return format!("[Launching] {}", self.progress_msg);
        }
        match (&self.selected_exe, &self.analysis) {
            (Some(p), Some(a)) => {
                let exe_name = p
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "target.exe".to_string());
                let server = self.server_name().unwrap_or(exe_name);
                if a.is_installer {
                    format!("[Ready] {server} (Setup Mode)")
                } else {
                    let dxvk_tag = if self.config.dxvk_enabled { "DXVK" } else { "WineD3D" };
                    let guard_tag = if let Some(known) = a.guards.iter().find(|g| !g.is_rebranded) {
                        known.name.as_str()
                    } else if let Some(first) = a.guards.first() {
                        first.file_name.as_str()
                    } else {
                        "vSRO"
                    };
                    format!("[Ready] {server} ({guard_tag} + {dxvk_tag})")
                }
            }
            _ => "[Ready] Click Select .exe on bottom bar".to_string(),
        }
    }

    pub fn notice_lines(&self) -> Vec<NoticeLine> {
        let mut lines = vec![
            NoticeLine {
                text: "Silkroad Linux Runtime (Alpha)".to_string(),
                color: 0xFAE9B6,
                bold: true,
            },
            NoticeLine {
                text: format!("Developer: {DEVELOPER_NAME} | License: MIT"),
                color: 0xC8BFA8,
                bold: false,
            },
            NoticeLine {
                text: "Pure Rust plug-and-play Silkroad Online".to_string(),
                color: 0xD8D0C0,
                bold: false,
            },
            NoticeLine {
                text: "compatibility layer for all Linux distros.".to_string(),
                color: 0xD8D0C0,
                bold: false,
            },
            NoticeLine {
                text: String::new(),
                color: 0xD8D0C0,
                bold: false,
            },
            NoticeLine {
                text: "[PE / DLL Analysis & Environment]".to_string(),
                color: 0xFFD200,
                bold: true,
            },
        ];

        if let Some(a) = &self.analysis {
            if let Some(server) = self.server_name() {
                lines.push(NoticeLine {
                    text: format!("- Server: {server}"),
                    color: 0xFFD200,
                    bold: true,
                });
            }
            lines.push(NoticeLine {
                text: format!("- Target: {} ({})", a.target_name, a.arch.as_str()),
                color: 0xEAE3D2,
                bold: false,
            });
            lines.push(NoticeLine {
                text: format!("- Guard: {}", a.guard_summary()),
                color: if a.guards.is_empty() { 0xE6D8A8 } else { 0x7CE08A },
                bold: false,
            });
            if !a.packers.is_empty() {
                let pack_label = a
                    .packers
                    .iter()
                    .take(2)
                    .map(|p| p.label())
                    .collect::<Vec<_>>()
                    .join(", ");
                lines.push(NoticeLine {
                    text: format!("- Packer: {pack_label}"),
                    color: 0xF5B971,
                    bold: false,
                });
            }
            lines.push(NoticeLine {
                text: format!(
                    "- Scan: {} ms ({} DLL, H={:.2})",
                    a.scan_duration_ms,
                    a.scanned_dll_count,
                    a.max_entropy()
                ),
                color: 0xC8BFA8,
                bold: false,
            });
        } else {
            lines.push(NoticeLine {
                text: "- Target: None selected (Click Select .exe)".to_string(),
                color: 0xC8BFA8,
                bold: false,
            });
        }

        let short_gpu = truncate_chars(&self.gpu_summary, 28);
        lines.push(NoticeLine {
            text: format!(
                "- GPU: {short_gpu} ({})",
                if self.config.dxvk_enabled { "DXVK GPL" } else { "WineD3D" }
            ),
            color: 0xEAE3D2,
            bold: false,
        });
        lines.push(NoticeLine {
            text: format!("- Fonts: {}/15 Core .ttf + ClearType", self.fonts_count),
            color: if self.fonts_count >= 15 { 0x7CE08A } else { 0xF5C97B },
            bold: false,
        });
        let disk_tag = self
            .disk_info
            .as_ref()
            .map(|d| d.bus_type.to_ascii_uppercase())
            .unwrap_or_else(|| "Disk".to_string());
        lines.push(NoticeLine {
            text: format!("- Anti-VM: {disk_tag} + {}", self.acpi_status.short_label()),
            color: if self.acpi_status.is_complete() {
                0x7CE08A
            } else {
                0xF5C97B
            },
            bold: false,
        });
        lines.push(NoticeLine {
            text: format!(
                "- Sync: {} | TR-Q: {}",
                self.sync_summary,
                self.config.tr_keyboard_mode.label()
            ),
            color: 0xD8D0C0,
            bold: false,
        });
        lines
    }

    pub fn max_notice_scroll(&self) -> usize {
        self.notice_lines().len().saturating_sub(15)
    }

    pub fn scroll_notice(&mut self, delta: i32) {
        let max_s = self.max_notice_scroll() as i32;
        let next = (self.notice_scroll as i32 + delta).clamp(0, max_s);
        self.notice_scroll = next as usize;
    }

    pub fn cycle_resolution(&mut self) {
        let idx = RESOLUTIONS
            .iter()
            .position(|r| *r == self.config.resolution)
            .unwrap_or(0);
        self.config.resolution = RESOLUTIONS[(idx + 1) % RESOLUTIONS.len()].to_string();
    }

    pub fn cycle_runner(&mut self) {
        if self.runners.is_empty() {
            return;
        }
        let idx = self
            .runners
            .iter()
            .position(|r| r == &self.config.runner)
            .unwrap_or(0);
        self.config.runner = self.runners[(idx + 1) % self.runners.len()].clone();
    }

    pub fn toggle_launch_mode(&mut self) {
        self.config.launch_mode = match self.config.launch_mode {
            LaunchMode::DirectClient => LaunchMode::Launcher,
            LaunchMode::Launcher => LaunchMode::DirectClient,
        };
    }

    pub fn hit_test(&self, px: i32, py: i32) -> Option<HitTarget> {
        if layout::REPO_LINK.contains(px, py) {
            return Some(HitTarget::RepoLink);
        }
        if layout::BTN_OPTION.contains(px, py) {
            return Some(HitTarget::OptionBtn);
        }
        if layout::BTN_SELECT_EXE.contains(px, py) {
            return Some(HitTarget::SelectExeBtn);
        }
        if layout::SELECTED_EXE_BOX.contains(px, py) {
            return Some(HitTarget::SelectedExeBox);
        }
        if layout::BTN_EXIT.contains(px, py) {
            return Some(HitTarget::ExitBtn);
        }
        if !self.is_updating && layout::BTN_START.contains(px, py) {
            return Some(HitTarget::StartBtn);
        }

        if self.viewing_options {
            if layout::OPT_RES_BOX.contains(px, py) {
                return Some(HitTarget::OptResolution);
            }
            if layout::OPT_RUNNER_BOX.contains(px, py) {
                return Some(HitTarget::OptRunner);
            }
            if layout::OPT_MODE_BOX.contains(px, py) {
                return Some(HitTarget::OptLaunchMode);
            }
            if layout::OPT_KBD_BOX.contains(px, py) {
                return Some(HitTarget::OptTurkishKbd);
            }
            if layout::OPT_DXVK_CHECK.contains(px, py) {
                return Some(HitTarget::OptDxvkToggle);
            }
            if layout::OPT_SAVE.contains(px, py) {
                return Some(HitTarget::OptSave);
            }
        } else {
            if layout::SCROLL_UP.contains(px, py) {
                return Some(HitTarget::ScrollUp);
            }
            if layout::SCROLL_DOWN.contains(px, py) {
                return Some(HitTarget::ScrollDown);
            }
        }

        if self.has_many_divisions() && layout::DIVISIONS_LIST.contains(px, py) {
            let row = ((py - layout::DIVISIONS_LIST.y) / layout::DIVISION_ROW_H) as usize;
            if row < self.division_entries().len() {
                return Some(HitTarget::DivisionRow(row));
            }
        }

        if layout::HEADER_DRAG.contains(px, py) || (py < 398 && px < 410) {
            return Some(HitTarget::HeaderDrag);
        }
        None
    }

    pub fn apply_worker_event(&mut self, ev: WorkerEvent) {
        match ev {
            WorkerEvent::Progress { percent, message } => {
                self.is_updating = true;
                self.progress_pct = percent.min(100);
                self.progress_msg = message;
            }
            WorkerEvent::GameLaunched => {
                self.is_updating = false;
                self.progress_pct = 100;
                self.progress_msg = "Launching game, please wait...".to_string();
                self.should_quit = true;
            }
            WorkerEvent::Failed(err) => {
                self.is_updating = false;
                self.last_error = Some(err);
            }
        }
    }
}

pub fn truncate_chars(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let collected: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        let trimmed: String = collected.chars().take(max_chars.saturating_sub(3)).collect();
        format!("{trimmed}...")
    } else {
        collected
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_state() -> LauncherState {
        LauncherState::from_env_snapshot(EnvSnapshot {
            gpu_summary: "NVIDIA GeForce GTX 1650".into(),
            sync_summary: "fsync".into(),
            disk_info: None,
            acpi_status: AcpiBridgeStatus::ReadyCached(4),
            fonts_count: 15,
            runners: vec!["Auto".into(), "wine-sro-custom".into()],
            config: LauncherConfig::default(),
            config_path: None,
        })
    }

    #[test]
    fn hit_tests_simplified_bottom_bar_and_options() {
        let mut st = sample_state();
        assert_eq!(st.hit_test(650, 20), Some(HitTarget::RepoLink));
        assert_eq!(st.hit_test(40, 410), Some(HitTarget::OptionBtn));
        assert_eq!(st.hit_test(160, 410), Some(HitTarget::SelectExeBtn));
        assert_eq!(st.hit_test(300, 410), Some(HitTarget::SelectedExeBox));
        assert_eq!(st.hit_test(440, 410), Some(HitTarget::ExitBtn));
        assert_eq!(st.hit_test(600, 410), Some(HitTarget::StartBtn));

        st.viewing_options = true;
        assert_eq!(st.hit_test(440, 205), Some(HitTarget::OptResolution));
        assert_eq!(st.hit_test(680, 355), Some(HitTarget::OptSave));
    }

    #[test]
    fn derives_server_name_from_folder_and_credits_developer_natanz() {
        let mut st = sample_state();
        st.selected_exe = Some(PathBuf::from("/home/user/Games/SeaSRO/Silkroad.exe"));
        assert_eq!(st.server_name().as_deref(), Some("SeaSRO"));
        assert_eq!(st.exe_slot_label(), "SeaSRO");

        let lines = st.notice_lines();
        assert!(lines.iter().any(|l| l.text.contains("DeveloperNatanz")));
        assert!(!lines.iter().any(|l| l.text.contains("halillcam")));

        st.apply_worker_event(WorkerEvent::Progress {
            percent: 81,
            message: "Launching game, please wait...".into(),
        });
        assert!(st.is_updating);
        assert_eq!(st.progress_pct, 81);
        assert!(st.status_bar_text().contains("[Launching]"));

        st.apply_worker_event(WorkerEvent::GameLaunched);
        assert!(st.should_quit);
        assert_eq!(st.progress_pct, 100);
    }
}
