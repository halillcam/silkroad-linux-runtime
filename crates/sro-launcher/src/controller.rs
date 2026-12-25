use std::path::PathBuf;
use std::sync::mpsc;

use sro_core::ExeRole;
use tracing::info;

use crate::service::{LaunchRequest, LauncherBackend};
use crate::state::{HitTarget, LauncherState, WorkerEvent, GITHUB_REPO_URL};

/// Pure UI intents emitted by the view layer (`ui`) and handled by `LauncherController`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiAction {
    Click(HitTarget),
    ScrollNotice(i32),
    KeyEnter,
    CloseRequested,
}

/// Pure business-logic controller decoupled from X11 rendering.
/// Manages PE analysis, executable selection, settings persistence, and `sro-runtime` launch triggers.
pub struct LauncherController<B: LauncherBackend> {
    backend: B,
    state: LauncherState,
    worker_tx: mpsc::Sender<WorkerEvent>,
    worker_rx: mpsc::Receiver<WorkerEvent>,
}

impl<B: LauncherBackend> LauncherController<B> {
    pub fn new(backend: B, initial_exe: Option<PathBuf>) -> Self {
        let env = backend.probe_environment();
        let mut state = LauncherState::from_env_snapshot(env);
        let (worker_tx, worker_rx) = mpsc::channel();

        let candidate = initial_exe.or_else(|| state.config.last_exe.clone());
        if let Some(path) = candidate {
            if path.is_file() || cfg!(test) {
                let analysis = backend.analyze_executable(&path);
                info!(
                    exe = %path.display(),
                    guard = %analysis.guard_summary(),
                    scan_ms = analysis.scan_duration_ms,
                    "analyzed initial executable"
                );
                state.set_target(path, analysis);
            }
        }

        Self {
            backend,
            state,
            worker_tx,
            worker_rx,
        }
    }

    pub fn state(&self) -> &LauncherState {
        &self.state
    }

    pub fn state_mut(&mut self) -> &mut LauncherState {
        &mut self.state
    }

    /// Drains any pending background worker progress/completion events. Returns `true` if state changed.
    pub fn poll_worker(&mut self) -> bool {
        let mut changed = false;
        while let Ok(ev) = self.worker_rx.try_recv() {
            self.state.apply_worker_event(ev);
            changed = true;
        }
        changed
    }

    /// Processes a single UI intent and returns `true` when the view should redraw.
    pub fn handle_action(&mut self, action: UiAction) -> bool {
        match action {
            UiAction::CloseRequested => {
                self.state.should_quit = true;
                true
            }
            UiAction::ScrollNotice(delta) => {
                if !self.state.viewing_options {
                    self.state.scroll_notice(delta);
                    true
                } else {
                    false
                }
            }
            UiAction::KeyEnter => {
                if !self.state.is_updating {
                    self.start_selected_or_prompt()
                } else {
                    false
                }
            }
            UiAction::Click(target) => self.handle_click(target),
        }
    }

    fn handle_click(&mut self, target: HitTarget) -> bool {
        match target {
            HitTarget::RepoLink => {
                self.backend.open_url(GITHUB_REPO_URL);
                false
            }
            HitTarget::ExitBtn => {
                self.state.should_quit = true;
                true
            }
            HitTarget::OptionBtn => {
                self.state.viewing_options = !self.state.viewing_options;
                true
            }
            HitTarget::SelectExeBtn | HitTarget::SelectedExeBox => self.prompt_and_select_exe(),
            HitTarget::ScrollUp => {
                self.state.scroll_notice(-2);
                true
            }
            HitTarget::ScrollDown => {
                self.state.scroll_notice(2);
                true
            }
            HitTarget::DivisionRow(row) => {
                if let Some((_, path, _)) = self.state.division_entries().into_iter().nth(row) {
                    self.select_executable(path);
                    true
                } else {
                    false
                }
            }
            HitTarget::OptResolution => {
                self.state.cycle_resolution();
                true
            }
            HitTarget::OptRunner => {
                self.state.cycle_runner();
                true
            }
            HitTarget::OptLaunchMode => {
                self.state.toggle_launch_mode();
                true
            }
            HitTarget::OptTurkishKbd => {
                self.state.config.tr_keyboard_mode = self.state.config.tr_keyboard_mode.next();
                true
            }
            HitTarget::OptDxvkToggle => {
                self.state.config.dxvk_enabled = !self.state.config.dxvk_enabled;
                true
            }
            HitTarget::OptSave => {
                self.persist_config();
                self.state.viewing_options = false;
                true
            }
            HitTarget::StartBtn => {
                if !self.state.is_updating {
                    self.start_selected_or_prompt()
                } else {
                    false
                }
            }
            HitTarget::HeaderDrag => false,
        }
    }

    fn prompt_and_select_exe(&mut self) -> bool {
        let start_dir = self
            .state
            .selected_exe
            .as_deref()
            .and_then(|p| p.parent())
            .map(PathBuf::from);
        if let Some(picked) = self
            .backend
            .pick_executable("Select Silkroad .EXE, Bot or Setup", start_dir.as_deref())
        {
            self.select_executable(picked);
            true
        } else {
            false
        }
    }

    fn select_executable(&mut self, path: PathBuf) {
        let analysis = self.backend.analyze_executable(&path);
        self.state.set_target(path, analysis);
        self.persist_config();
    }

    fn start_selected_or_prompt(&mut self) -> bool {
        if let Some(exe) = self.state.selected_exe.clone() {
            let is_installer = self.state.analysis.as_ref().is_some_and(|a| a.is_installer);
            let is_direct_client_exe = self
                .state
                .analysis
                .as_ref()
                .and_then(|a| a.executables.iter().find(|e| e.path == exe))
                .is_some_and(|e| e.role == ExeRole::Client);
            self.state.is_updating = true;
            self.state.progress_pct = 10;
            self.state.progress_msg = "Launching game, please wait...".to_string();
            self.state.last_error = None;
            self.backend.spawn_launch(
                LaunchRequest {
                    exe,
                    kind_override: None,
                    is_installer,
                    is_direct_client_exe,
                    config: self.state.config.clone(),
                },
                self.worker_tx.clone(),
            );
            true
        } else {
            self.prompt_and_select_exe()
        }
    }

    fn persist_config(&self) {
        if let Some(path) = &self.state.config_path {
            self.backend.save_config(path, &self.state.config);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::path::Path;

    use sro_core::{
        AnalysisReport, CompatProfile, DiscoveredExecutable, ExeRole, GuardFinding, LaunchMode,
        LauncherConfig, PeArch, TurkishKeyboardMode,
    };
    use sro_runtime::maxiguard::AcpiBridgeStatus;

    use super::*;
    use crate::service::EnvSnapshot;

    struct MockBackend {
        pick_result: RefCell<Option<PathBuf>>,
        saved_configs: RefCell<Vec<LauncherConfig>>,
        launched: RefCell<Vec<LaunchRequest>>,
        opened_urls: RefCell<Vec<String>>,
    }

    impl MockBackend {
        fn new() -> Self {
            Self {
                pick_result: RefCell::new(None),
                saved_configs: RefCell::new(Vec::new()),
                launched: RefCell::new(Vec::new()),
                opened_urls: RefCell::new(Vec::new()),
            }
        }
    }

    impl LauncherBackend for MockBackend {
        fn probe_environment(&self) -> EnvSnapshot {
            EnvSnapshot {
                gpu_summary: "NVIDIA GeForce GTX 1650".into(),
                sync_summary: "fsync".into(),
                disk_info: None,
                acpi_status: AcpiBridgeStatus::ReadyCached(4),
                fonts_count: 15,
                runners: vec!["Auto".into(), "wine-sro-custom".into()],
                config: LauncherConfig::default(),
                config_path: Some(PathBuf::from("/tmp/mock-launcher.conf")),
            }
        }

        fn analyze_executable(&self, path: &Path) -> AnalysisReport {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            AnalysisReport {
                target: path.to_path_buf(),
                target_name: name,
                arch: PeArch::Pe32,
                scan_duration_ms: 4,
                has_pk2: true,
                is_installer: false,
                installer_kind: None,
                guards: vec![GuardFinding {
                    name: "MaxiGuard".into(),
                    file_name: "MaxiGuard.dll".into(),
                    is_rebranded: false,
                    reason: "known".into(),
                }],
                packers: Vec::new(),
                anti_vm_apis: vec!["SetupDiEnumDeviceInfo".into()],
                font_gdi_apis: vec!["CreateFontA".into()],
                dx_vc_dlls: vec!["d3dx9_43.dll".into()],
                max_section_entropy_x100: 780,
                profile: CompatProfile {
                    needs_anti_vm: true,
                    needs_core_fonts: true,
                    needs_cleartype: true,
                    needs_cp1254: true,
                    needs_dxvk_gpl: true,
                    needs_sync: true,
                    needs_dotnet48: false,
                    safe_full_compat: true,
                    recommended_overrides: vec!["d3dx9_43".into()],
                },
                executables: vec![
                    DiscoveredExecutable {
                        name: "GoldenClient.exe".into(),
                        path: PathBuf::from("/games/Golden/GoldenClient.exe"),
                        role: ExeRole::Client,
                    },
                    DiscoveredExecutable {
                        name: "Silkroad.exe".into(),
                        path: PathBuf::from("/games/Golden/Silkroad.exe"),
                        role: ExeRole::Launcher,
                    },
                ],
                scanned_dll_count: 9,
            }
        }

        fn save_config(&self, _path: &Path, config: &LauncherConfig) {
            self.saved_configs.borrow_mut().push(config.clone());
        }

        fn pick_executable(&self, _title: &str, _start_dir: Option<&Path>) -> Option<PathBuf> {
            self.pick_result.borrow_mut().take()
        }

        fn open_url(&self, url: &str) {
            self.opened_urls.borrow_mut().push(url.to_string());
        }

        fn spawn_launch(&self, req: LaunchRequest, tx: mpsc::Sender<WorkerEvent>) {
            self.launched.borrow_mut().push(req);
            let _ = tx.send(WorkerEvent::Progress {
                percent: 55,
                message: "Launching game, please wait...".into(),
            });
            let _ = tx.send(WorkerEvent::GameLaunched);
        }
    }

    #[test]
    fn selects_exe_switches_division_saves_options_and_triggers_launch_without_x11() {
        let mock = MockBackend::new();
        *mock.pick_result.borrow_mut() = Some(PathBuf::from("/games/Golden/GoldenClient.exe"));

        let mut ctrl = LauncherController::new(mock, None);
        assert!(ctrl.state().selected_exe.is_none());

        // Select .EXE via bottom button
        assert!(ctrl.handle_action(UiAction::Click(HitTarget::SelectExeBtn)));
        assert_eq!(
            ctrl.state().selected_exe,
            Some(PathBuf::from("/games/Golden/GoldenClient.exe"))
        );
        assert_eq!(ctrl.backend.saved_configs.borrow().len(), 1);
        assert!(ctrl.state().has_many_divisions());

        // Switch to Silkroad.exe from Division List
        assert!(ctrl.handle_action(UiAction::Click(HitTarget::DivisionRow(1))));
        assert_eq!(
            ctrl.state().selected_exe,
            Some(PathBuf::from("/games/Golden/Silkroad.exe"))
        );

        // Toggle options, change runner/mode/kbd, save
        ctrl.handle_action(UiAction::Click(HitTarget::OptionBtn));
        assert!(ctrl.state().viewing_options);
        ctrl.handle_action(UiAction::Click(HitTarget::OptRunner));
        ctrl.handle_action(UiAction::Click(HitTarget::OptLaunchMode));
        ctrl.handle_action(UiAction::Click(HitTarget::OptTurkishKbd));
        ctrl.handle_action(UiAction::Click(HitTarget::OptSave));
        assert!(!ctrl.state().viewing_options);
        assert_eq!(ctrl.state().config.runner, "wine-sro-custom");
        assert_eq!(ctrl.state().config.launch_mode, LaunchMode::DirectClient);
        assert_eq!(
            ctrl.state().config.tr_keyboard_mode,
            TurkishKeyboardMode::EnUsAscii
        );

        // Start triggers backend launch and GameLaunched auto-closes launcher
        assert!(ctrl.handle_action(UiAction::Click(HitTarget::StartBtn)));
        assert!(ctrl.state().is_updating);
        assert_eq!(ctrl.backend.launched.borrow().len(), 1);
        assert!(ctrl.poll_worker());
        assert!(!ctrl.state().is_updating);
        assert_eq!(ctrl.state().progress_pct, 100);
        assert!(ctrl.state().should_quit);

        // Repo link & Exit
        ctrl.handle_action(UiAction::Click(HitTarget::RepoLink));
        assert_eq!(ctrl.backend.opened_urls.borrow().len(), 1);
        ctrl.handle_action(UiAction::Click(HitTarget::ExitBtn));
        assert!(ctrl.state().should_quit);
    }

    #[test]
    fn updates_server_name_from_selected_directory_on_pick() {
        let mock = MockBackend::new();
        *mock.pick_result.borrow_mut() = Some(PathBuf::from("/games/SeaSRO/Silkroad.exe"));
        let mut ctrl = LauncherController::new(mock, None);
        ctrl.handle_action(UiAction::Click(HitTarget::SelectExeBtn));
        assert_eq!(ctrl.state().server_name().as_deref(), Some("SeaSRO"));
        assert!(ctrl.state().status_bar_text().contains("SeaSRO"));
    }
}
