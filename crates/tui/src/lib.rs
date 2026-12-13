//! Presentation, bounded result histories and keyboard. No signal processing here.
mod experiment_library;
mod history;
mod render;
mod replay_panel;
pub use replay_panel::{ReplayPanelSnapshot, ReplayPanelState, ReplayPanelUi};
pub mod settings;
mod settings_ui;
mod waveform;
use core_types::*;
pub use crossterm::event::KeyCode;
use crossterm::{
    cursor,
    event::{self, Event as TerminalEvent, KeyEvent, KeyEventKind, KeyModifiers},
    execute,
    terminal::{self, EnterAlternateScreen, LeaveAlternateScreen},
};
pub use experiment_library::Selection;
use history::BandHistory;
use ratatui::{backend::CrosstermBackend, Terminal};
use settings::{Settings, WaveMode};
use settings_ui::{Field, FIELDS};
use std::{
    io::{self, IsTerminal},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, SyncSender},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

pub struct UiOptions {
    pub settings: Settings,
    pub settings_path: PathBuf,
    pub interrupt: Arc<AtomicBool>,
    pub data_directory_locked: bool,
    pub experiment_directory: String,
    pub experiment_session_name: String,
    pub plugin_registry_path: PathBuf,
    pub experiment: Option<ExperimentUi>,
    pub presentation: TerminalPresentation,
    pub guided: Option<GuidedOptions>,
    /// Provenance for the active runtime when no guided Home configuration exists.
    pub sample_rate_source: String,
    pub sample_rate_base_hz: f64,
    /// Dashboard opened by the interactive Home returns to Home on `Esc`.
    /// Direct CLI dashboards keep their existing exit behaviour.
    pub return_to_home: bool,
    pub replay_panel: Option<ReplayPanelUi>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalPresentation {
    Inline,
    Alternate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalPlan {
    pub raw_mode: bool,
    pub hide_cursor: bool,
    pub alternate_screen: bool,
    pub restore_on_drop: bool,
}

impl TerminalPresentation {
    pub fn plan(self) -> TerminalPlan {
        TerminalPlan {
            raw_mode: true,
            hide_cursor: true,
            alternate_screen: self == Self::Alternate,
            restore_on_drop: true,
        }
    }
}
#[derive(Clone)]
pub struct ExperimentUi {
    pub managed_session: bool,
    pub snapshot: Arc<Mutex<experiment::Snapshot>>,
    pub commands: SyncSender<experiment::Control>,
}

pub enum UiAction {
    StartGuidedSession { selection: Selection },
    ReturnToSaving,
    StartRecording,
    PauseResumeExperiment,
    CancelExperiment,
    ContinueQueue,
    FinishSession,
    ReplayInput(PathBuf),
    AnalyzeInput { input: PathBuf, output: PathBuf },
    ReplaySessionItem(usize),
    AnalyzeSessionItem(usize),
    LaunchDashboard(DashboardRequest),
    ReturnHome,
    OpenPlugins,
    OpenSettings,
    Exit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DashboardRequest {
    Live,
    Replay(PathBuf),
    Demo,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DashboardMode {
    Live,
    Replay,
    Demo,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReturnContext {
    Home,
    Dashboard { mode: DashboardMode },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreflightReadiness {
    Waiting,
    Ready,
    Warning,
    Critical,
}

#[derive(Debug, Clone)]
pub struct PreflightSnapshot {
    pub run_id: u64,
    pub readiness: PreflightReadiness,
    pub source: String,
    pub ports: Vec<String>,
    pub channels: Vec<String>,
    pub nominal_rate_hz: f64,
    pub actual_rate_hz: f64,
    pub received_samples: u64,
    pub lost_samples: u64,
    pub errors: u64,
    pub ranges: Vec<(String, f64, f64)>,
    pub warnings: Vec<String>,
    pub fatal_error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SessionItemSnapshot {
    pub name: String,
    pub status: experiment::ItemStatus,
    pub completed_trials: usize,
    pub total_trials: usize,
    pub recording_path: Option<PathBuf>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone)]
pub enum AppEvent {
    PreflightStarted {
        run_id: u64,
    },
    PreflightSnapshot(PreflightSnapshot),
    PreflightStopped {
        run_id: u64,
    },
    OperationFailed {
        run_id: u64,
        message: String,
    },
    ExperimentStarted {
        run_id: u64,
        snapshot: experiment::Snapshot,
    },
    ExperimentSnapshot {
        run_id: u64,
        snapshot: experiment::Snapshot,
        recording_active: bool,
        rate_hz: f64,
        lost_samples: u64,
        errors: u64,
        ranges: Vec<(String, f64, f64)>,
    },
    SignalBlock {
        run_id: u64,
        block: Arc<ProcessedSignalBlock>,
    },
    SessionItemCommitted {
        run_id: u64,
        item: SessionItemSnapshot,
        next_name: Option<String>,
    },
    SessionFinished {
        run_id: u64,
        directory: PathBuf,
        items: Vec<SessionItemSnapshot>,
    },
    AnalysisFinished {
        path: PathBuf,
    },
    AnalysisFailed {
        message: String,
    },
    ReplayStarted {
        run_id: u64,
        path: PathBuf,
    },
    ReplayFinished {
        run_id: u64,
        message: String,
    },
}

#[derive(Clone)]
pub struct GuidedBridge {
    pub actions: SyncSender<UiAction>,
    pub events: Arc<Mutex<Receiver<AppEvent>>>,
}

pub struct UiExit {
    pub settings: Settings,
    pub action: UiAction,
}

#[derive(Clone)]
pub struct GuidedOptions {
    pub protocols_directory: PathBuf,
    pub output_root: PathBuf,
    pub demo: bool,
    pub configuration: ActiveConfigurationOwned,
    pub folder_access: Arc<dyn FolderAccess>,
    pub bridge: GuidedBridge,
    pub dashboard_resume: Option<DashboardResume>,
}

#[derive(Debug, Clone)]
pub struct DashboardResume {
    pub request: DashboardRequest,
    pub message: String,
}

pub trait FolderAccess: Send + Sync {
    fn directories(&self, root: &std::path::Path) -> Result<Vec<PathBuf>>;
    fn create_directory(&self, root: &std::path::Path, name: &str) -> Result<PathBuf>;
    fn validate_directory(&self, path: &std::path::Path) -> Result<()>;
}

#[derive(Clone)]
pub struct ActiveConfigurationOwned {
    pub file: String,
    pub source: String,
    pub ports: Vec<String>,
    pub channels: Vec<String>,
    pub sample_rate_hz: f64,
    /// Where the effective nominal rate came from after CLI/config/default resolution.
    pub sample_rate_source: String,
    /// The value before any higher-precedence override was applied.
    pub sample_rate_base_hz: f64,
}
struct TerminalGuard {
    plan: TerminalPlan,
}
impl Drop for TerminalGuard {
    fn drop(&mut self) {
        restore(self.plan);
    }
}

fn enter_terminal(plan: TerminalPlan) -> Result<TerminalGuard> {
    if plan.raw_mode {
        terminal::enable_raw_mode().map_err(|e| e.to_string())?;
    }
    let guard = TerminalGuard { plan };
    if plan.alternate_screen {
        execute!(io::stdout(), EnterAlternateScreen).map_err(|e| e.to_string())?;
    }
    if plan.hide_cursor {
        execute!(io::stdout(), cursor::Hide).map_err(|e| e.to_string())?;
    }
    Ok(guard)
}

type PanicHook = Box<dyn Fn(&std::panic::PanicHookInfo<'_>) + Sync + Send + 'static>;

struct PanicHookGuard {
    previous: Arc<Mutex<Option<PanicHook>>>,
}

impl PanicHookGuard {
    fn install(plan: TerminalPlan) -> Self {
        let previous = Arc::new(Mutex::new(Some(std::panic::take_hook())));
        let hook_previous = Arc::clone(&previous);
        std::panic::set_hook(Box::new(move |info| {
            restore(plan);
            if let Ok(previous) = hook_previous.lock() {
                if let Some(previous) = previous.as_ref() {
                    previous(info);
                }
            }
        }));
        Self { previous }
    }
}

impl Drop for PanicHookGuard {
    fn drop(&mut self) {
        // The hook API cannot be changed from a panicking thread. For an
        // ordinary return and every Result error, replace our hook with the
        // exact hook that was active before this TUI run.
        if std::thread::panicking() {
            return;
        }
        let _installed = std::panic::take_hook();
        if let Ok(mut previous) = self.previous.lock() {
            if let Some(previous) = previous.take() {
                std::panic::set_hook(previous);
            }
        }
    }
}

fn restore(plan: TerminalPlan) {
    if !plan.restore_on_drop {
        return;
    }
    if plan.raw_mode {
        let _ = terminal::disable_raw_mode();
    }
    if plan.alternate_screen {
        let _ = execute!(io::stdout(), LeaveAlternateScreen);
    }
    if plan.hide_cursor {
        let _ = execute!(io::stdout(), cursor::Show);
    }
    let _ = execute!(io::stdout(), crossterm::style::ResetColor);
}
#[derive(Clone)]
enum EditTarget {
    Setting(Field),
    Session(usize),
    Marker,
    PluginPath,
    PluginFilter,
}
#[derive(Clone)]
enum Overlay {
    Help,
    Quit,
    Reset,
    Edit(EditTarget, String),
    Summary(RecordingSummary),
    Details(Field),
    PluginDetails,
    ExperimentCancel,
}
struct View {
    replay_panel: Option<ReplayPanelUi>,
    page: usize,
    paused: bool,
    settings: Settings,
    settings_path: PathBuf,
    dirty: bool,
    history: Vec<waveform::History>,
    band_history: BandHistory,
    latest: Option<Arc<ProcessedSignalBlock>>,
    spectrum: Option<SpectrumSnapshot>,
    bands: Vec<BandPower>,
    overlay: Option<Overlay>,
    message: String,
    selection: usize,
    session_selection: usize,
    session: SessionConfig,
    directory: String,
    directory_locked: bool,
    experiment_directory: String,
    experiment_session_name: String,
    record_requested: bool,
    seen_summary: Option<(String, u64)>,
    last_event: Option<(u64, String, String)>,
    source_finished_seen: bool,
    plugins: Vec<plugins::PluginInfo>,
    plugin_registry_path: PathBuf,
    plugin_selection: usize,
    plugin_filter: String,
    experiment: Option<ExperimentUi>,
    guided: Option<GuidedState>,
    service: Option<ServiceState>,
    return_to_home: bool,
    dashboard_mode: DashboardMode,
    sample_rate_source: String,
    sample_rate_base_hz: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GuidedPage {
    Home,
    Program,
    Saving,
    FolderPicker,
    Preflight,
    Experiment,
    Diagnostics,
    BetweenExperiments,
    Summary,
    HomeReplayInput,
    HomeAnalyzeInput,
    HomeLiveSetup,
    HomeDemoSetup,
    AnalysisResult,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ServicePage {
    Menu,
    Settings,
    Plugins,
    Help,
    About,
}

struct ServiceState {
    page: ServicePage,
    return_context: ReturnContext,
    selection: usize,
    settings_snapshot: Settings,
    confirm_unsaved: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GuidedFocus {
    Library,
    Session,
}

struct GuidedState {
    page: GuidedPage,
    options: GuidedOptions,
    entries: Vec<experiment::Entry>,
    warnings: Vec<String>,
    queue: experiment::Queue,
    library_selection: usize,
    session_selection: usize,
    focus: GuidedFocus,
    root: PathBuf,
    name: String,
    folder_selection: usize,
    folder_entries: Vec<PathBuf>,
    message: String,
    editing: Option<GuidedEdit>,
    active_run_id: Option<u64>,
    pending: bool,
    preflight: Option<PreflightSnapshot>,
    experiment: Option<experiment::Snapshot>,
    recording_active: bool,
    runtime_rate_hz: f64,
    runtime_lost: u64,
    runtime_errors: u64,
    runtime_ranges: Vec<(String, f64, f64)>,
    completed_item: Option<SessionItemSnapshot>,
    next_name: Option<String>,
    summary_directory: Option<PathBuf>,
    summary_items: Vec<SessionItemSnapshot>,
    summary_selection: usize,
    diagnostics_return: GuidedPage,
    replay_active: bool,
    finish_confirmation: bool,
    analysis_result: Option<PathBuf>,
}

impl GuidedState {
    fn open_folder(&mut self, path: PathBuf) {
        match self.options.folder_access.directories(&path) {
            Ok(entries) => {
                self.root = path;
                self.folder_entries = entries;
                self.folder_selection = 0;
                self.message.clear();
            }
            Err(error) => {
                self.message = format!("Не удалось открыть папку {}: {error}", path.display());
            }
        }
    }
}

enum GuidedEdit {
    Name(String),
    Path(String),
    FolderName(String),
    ReplayPath(String),
    AnalyzeInput(String),
    AnalyzeOutput { input: PathBuf, value: String },
}
impl View {
    fn apply_app_event(&mut self, event: AppEvent) {
        let event = match event {
            AppEvent::SignalBlock { run_id, block } => {
                if self.guided.as_ref().and_then(|state| state.active_run_id) == Some(run_id) {
                    self.accept(block);
                }
                return;
            }
            event => event,
        };
        let Some(state) = &mut self.guided else {
            return;
        };
        let event_run_id = match &event {
            AppEvent::PreflightStarted { run_id }
            | AppEvent::PreflightStopped { run_id }
            | AppEvent::OperationFailed { run_id, .. }
            | AppEvent::ExperimentStarted { run_id, .. }
            | AppEvent::ExperimentSnapshot { run_id, .. }
            | AppEvent::SessionItemCommitted { run_id, .. }
            | AppEvent::SessionFinished { run_id, .. } => Some(*run_id),
            AppEvent::PreflightSnapshot(snapshot) => Some(snapshot.run_id),
            AppEvent::SignalBlock { run_id, .. } => Some(*run_id),
            AppEvent::ReplayStarted { run_id, .. } | AppEvent::ReplayFinished { run_id, .. } => {
                Some(*run_id)
            }
            AppEvent::AnalysisFinished { .. } | AppEvent::AnalysisFailed { .. } => None,
        };
        if let (Some(active), Some(incoming)) = (state.active_run_id, event_run_id) {
            let opens_generation = matches!(
                event,
                AppEvent::PreflightStarted { .. }
                    | AppEvent::ExperimentStarted { .. }
                    | AppEvent::ReplayStarted { .. }
                    | AppEvent::OperationFailed { .. }
            );
            if (opens_generation && incoming < active) || (!opens_generation && incoming != active)
            {
                return;
            }
        }
        match event {
            AppEvent::PreflightStarted { run_id } => {
                state.active_run_id = Some(run_id);
                state.pending = false;
                state.page = GuidedPage::Preflight;
                state.message = "Ожидание данных".into();
            }
            AppEvent::PreflightSnapshot(snapshot) => {
                state.active_run_id = Some(snapshot.run_id);
                state.pending = false;
                state.preflight = Some(snapshot);
            }
            AppEvent::PreflightStopped { run_id } => {
                state.active_run_id = Some(run_id);
                state.pending = false;
                state.page = GuidedPage::Saving;
            }
            AppEvent::OperationFailed { run_id, message } => {
                state.active_run_id = Some(run_id);
                state.pending = false;
                state.message = message;
                if matches!(state.page, GuidedPage::Experiment | GuidedPage::Diagnostics) {
                    state.page = GuidedPage::Summary;
                }
            }
            AppEvent::ExperimentStarted { run_id, snapshot } => {
                state.active_run_id = Some(run_id);
                state.pending = false;
                state.experiment = Some(snapshot);
                state.page = GuidedPage::Experiment;
            }
            AppEvent::ExperimentSnapshot {
                run_id,
                snapshot,
                recording_active,
                rate_hz,
                lost_samples,
                errors,
                ranges,
            } => {
                state.active_run_id = Some(run_id);
                state.experiment = Some(snapshot);
                state.recording_active = recording_active;
                state.runtime_rate_hz = rate_hz;
                state.runtime_lost = lost_samples;
                state.runtime_errors = errors;
                state.runtime_ranges = ranges;
            }
            AppEvent::SignalBlock { .. } => unreachable!("signal blocks return above"),
            AppEvent::SessionItemCommitted {
                run_id,
                item,
                next_name,
            } => {
                state.active_run_id = Some(run_id);
                state.pending = false;
                state.completed_item = Some(item);
                state.next_name = next_name;
                state.page = GuidedPage::BetweenExperiments;
            }
            AppEvent::SessionFinished {
                run_id,
                directory,
                items,
            } => {
                state.active_run_id = Some(run_id);
                state.pending = false;
                state.summary_directory = Some(directory);
                state.summary_items = items;
                state.summary_selection = 0;
                state.page = GuidedPage::Summary;
            }
            AppEvent::AnalysisFinished { path } => {
                state.pending = false;
                state.message = format!("AnalysisBundle создан: {}", path.display());
                state.analysis_result = Some(path);
                state.page = GuidedPage::AnalysisResult;
            }
            AppEvent::AnalysisFailed { message } => {
                state.pending = false;
                state.message = format!("Анализ не выполнен: {message}");
                state.analysis_result = None;
                state.page = GuidedPage::AnalysisResult;
            }
            AppEvent::ReplayStarted { run_id, path } => {
                state.active_run_id = Some(run_id);
                state.pending = false;
                state.diagnostics_return = if state.summary_items.is_empty() {
                    GuidedPage::Home
                } else {
                    GuidedPage::Summary
                };
                state.page = GuidedPage::Diagnostics;
                state.replay_active = true;
                state.message = format!("Воспроизведение: {}", path.display());
            }
            AppEvent::ReplayFinished { run_id, message } => {
                state.active_run_id = Some(run_id);
                state.pending = false;
                state.replay_active = false;
                state.message = message;
            }
        }
    }

    fn reset_guided_home(&mut self) {
        if let Some(state) = &mut self.guided {
            state.page = GuidedPage::Home;
            state.queue = experiment::Queue::default();
            state.message.clear();
            state.preflight = None;
            state.experiment = None;
            state.completed_item = None;
            state.next_name = None;
            state.summary_directory = None;
            state.summary_items.clear();
            state.active_run_id = None;
            state.pending = false;
            state.replay_active = false;
            state.finish_confirmation = false;
            state.analysis_result = None;
        }
    }

    fn new(config: &Config, options: UiOptions) -> Self {
        let return_to_home = options.return_to_home;
        let sample_rate_source = options.sample_rate_source.clone();
        let sample_rate_base_hz = options.sample_rate_base_hz;
        let dashboard_mode = match config.source.mode.as_str() {
            "serial" | "serial-test" => DashboardMode::Live,
            "replay" => DashboardMode::Replay,
            _ => DashboardMode::Demo,
        };
        let plugin_registry_path = options.plugin_registry_path.clone();
        let (plugins, registry_error) = match plugins::Platform::open(&plugin_registry_path) {
            Ok(platform) => (platform.list(), None),
            Err(error) => (Vec::new(), Some(error.to_string())),
        };
        let unavailable = plugins
            .iter()
            .filter(|p| {
                matches!(
                    p.state,
                    plugins::PluginState::Unavailable | plugins::PluginState::Incompatible
                )
            })
            .count();
        Self {
            page: if options.experiment.is_some() {
                7
            } else {
                options.settings.general.start_tab.min(4)
            },
            paused: false,
            settings: options.settings,
            settings_path: options.settings_path,
            dirty: false,
            history: (0..config.source.channels)
                .map(|_| {
                    waveform::History::new(
                        (config.source.sample_rate_hz * 10.).ceil().min(100_000.) as usize,
                    )
                })
                .collect(),
            band_history: BandHistory::default(),
            latest: None,
            spectrum: None,
            bands: Vec::new(),
            overlay: None,
            message: if let Some(error) = registry_error {
                format!("Реестр плагинов недоступен: {error}")
            } else if unavailable == 0 {
                String::new()
            } else {
                format!(
                    "Недоступны подключённые плагины: {unavailable}. Откройте раздел «Плагины»."
                )
            },
            selection: 0,
            session_selection: 0,
            session: config.session.clone(),
            directory: config.recording_dir.clone(),
            directory_locked: options.data_directory_locked,
            experiment_directory: options.experiment_directory,
            experiment_session_name: options.experiment_session_name,
            record_requested: false,
            seen_summary: None,
            last_event: None,
            source_finished_seen: false,
            plugins,
            plugin_registry_path,
            plugin_selection: 0,
            plugin_filter: String::new(),
            experiment: options.experiment,
            service: None,
            return_to_home,
            replay_panel: options.replay_panel,
            dashboard_mode,
            sample_rate_source,
            sample_rate_base_hz,
            guided: options.guided.map(|guided| {
                let (page, root, message, editing) = match guided.dashboard_resume.as_ref() {
                    Some(DashboardResume {
                        request: DashboardRequest::Live,
                        message,
                    }) => (
                        GuidedPage::HomeLiveSetup,
                        guided.output_root.clone(),
                        message.clone(),
                        None,
                    ),
                    Some(DashboardResume {
                        request: DashboardRequest::Replay(path),
                        message,
                    }) => (
                        GuidedPage::HomeReplayInput,
                        if path.is_dir() {
                            path.clone()
                        } else {
                            path.parent()
                                .map_or_else(|| guided.output_root.clone(), Path::to_path_buf)
                        },
                        message.clone(),
                        Some(GuidedEdit::ReplayPath(path.display().to_string())),
                    ),
                    Some(DashboardResume {
                        request: DashboardRequest::Demo,
                        message,
                    }) => (
                        GuidedPage::HomeDemoSetup,
                        guided.output_root.clone(),
                        message.clone(),
                        None,
                    ),
                    None => (
                        GuidedPage::Home,
                        guided.output_root.clone(),
                        String::new(),
                        None,
                    ),
                };
                GuidedState {
                    page,
                    root,
                    name: if guided.demo {
                        "demo-session".into()
                    } else {
                        "eeg-session".into()
                    },
                    entries: experiment::discover(&guided.protocols_directory)
                        .map(|(entries, _)| entries)
                        .unwrap_or_default(),
                    warnings: experiment::discover(&guided.protocols_directory)
                        .map(|(_, warnings)| warnings)
                        .unwrap_or_default(),
                    options: guided,
                    queue: experiment::Queue::default(),
                    library_selection: 0,
                    session_selection: 0,
                    focus: GuidedFocus::Library,
                    folder_selection: 0,
                    folder_entries: Vec::new(),
                    message,
                    editing,
                    active_run_id: None,
                    pending: false,
                    preflight: None,
                    experiment: None,
                    recording_active: false,
                    runtime_rate_hz: 0.0,
                    runtime_lost: 0,
                    runtime_errors: 0,
                    runtime_ranges: Vec::new(),
                    completed_item: None,
                    next_name: None,
                    summary_directory: None,
                    summary_items: Vec::new(),
                    summary_selection: 0,
                    diagnostics_return: GuidedPage::Experiment,
                    replay_active: false,
                    finish_confirmation: false,
                    analysis_result: None,
                }
            }),
        }
    }
    fn accept(&mut self, b: Arc<ProcessedSignalBlock>) {
        if self.paused {
            return;
        }
        let missed_display_blocks = self
            .latest
            .as_ref()
            .is_some_and(|last| b.sequence != last.sequence.saturating_add(1));
        // A pending FFT is not a discontinuity. Invalidate only channels whose
        // DSP state was reset; another channel can still have a usable frame.
        let invalidated: Vec<_> = b
            .raw_channels
            .iter()
            .enumerate()
            .filter_map(|(index, channel)| {
                let invalid = missed_display_blocks
                    || b.flags.contains(&SignalFlag::Disconnected)
                    || b.sample_metadata.get(index).is_some_and(|samples| {
                        samples.iter().any(|sample| {
                            !sample.sample_valid
                                || self
                                    .spectrum
                                    .as_ref()
                                    .and_then(|spectrum| {
                                        spectrum.channels.iter().find(|s| s.channel == channel.id)
                                    })
                                    .is_some_and(|spectrum| {
                                        spectrum.segment_id != sample.segment_id
                                    })
                        })
                    });
                invalid.then_some(channel.id.as_str())
            })
            .collect();
        if let Some(spectrum) = &mut self.spectrum {
            spectrum
                .channels
                .retain(|channel| !invalidated.contains(&channel.channel.as_str()));
        }
        self.bands
            .retain(|band| !invalidated.contains(&band.channel.as_str()));
        for (i, c) in b.raw_channels.iter().enumerate() {
            if let Some(history) = self.history.get_mut(i) {
                let broken = self
                    .latest
                    .as_ref()
                    .is_some_and(|last| b.sequence != last.sequence.saturating_add(1))
                    || b.flags.iter().any(|f| {
                        matches!(
                            f,
                            SignalFlag::LostSample
                                | SignalFlag::InvalidPacket
                                | SignalFlag::Disconnected
                        )
                    });
                history.accept(
                    c,
                    b.filtered_channels.get(i),
                    broken,
                    b.sample_rate_hz,
                    self.settings.waveform.gap_tolerance,
                );
            }
        }
        self.band_history
            .accept(&b, self.settings.spectral.history_seconds);
        if let Some(incoming) = &b.spectrum {
            if let Some(cached) = &mut self.spectrum {
                cached.timestamp_ns = incoming.timestamp_ns;
                cached.frequencies.clone_from(&incoming.frequencies);
                for channel in &incoming.channels {
                    cached.channels.retain(|old| old.channel != channel.channel);
                    cached.channels.push(channel.clone());
                }
            } else {
                self.spectrum = Some(incoming.clone());
            }
        }
        if let Some(powers) = &b.band_power {
            for power in powers {
                self.bands
                    .retain(|old| old.channel != power.channel || old.band != power.band);
                self.bands.push(power.clone());
            }
        }
        if b.flags.contains(&SignalFlag::ChannelMismatch) {
            for band in &mut self.bands {
                band.asymmetry = None;
            }
        }
        self.latest = Some(b);
    }

    fn guided_key(&mut self, key: KeyEvent) -> Option<UiAction> {
        if key.kind != KeyEventKind::Press {
            return None;
        }
        let state = self.guided.as_mut()?;
        if let Some(editing) = &mut state.editing {
            match key.code {
                KeyCode::Esc => {
                    state.editing = None;
                    if matches!(
                        state.page,
                        GuidedPage::HomeReplayInput | GuidedPage::HomeAnalyzeInput
                    ) {
                        state.page = GuidedPage::Home;
                    }
                }
                KeyCode::Enter => {
                    let value = match state.editing.take()? {
                        GuidedEdit::Name(value) => {
                            match experiment::validate_name(&value) {
                                Ok(()) => state.name = value,
                                Err(error) => state.message = error,
                            }
                            return None;
                        }
                        GuidedEdit::Path(value) => value,
                        GuidedEdit::FolderName(value) => {
                            match state
                                .options
                                .folder_access
                                .create_directory(&state.root, &value)
                            {
                                Ok(path) => {
                                    state.open_folder(state.root.clone());
                                    state.message = format!("Папка создана: {}", path.display());
                                }
                                Err(error) => state.message = error,
                            }
                            return None;
                        }
                        GuidedEdit::ReplayPath(value) => {
                            state.editing = None;
                            let input = PathBuf::from(value);
                            return Some(UiAction::LaunchDashboard(DashboardRequest::Replay(
                                input,
                            )));
                        }
                        GuidedEdit::AnalyzeInput(value) => {
                            state.editing = Some(GuidedEdit::AnalyzeOutput {
                                input: PathBuf::from(value),
                                value: "analysis".into(),
                            });
                            return None;
                        }
                        GuidedEdit::AnalyzeOutput { input, value } => {
                            state.editing = None;
                            state.pending = true;
                            return Some(UiAction::AnalyzeInput {
                                input,
                                output: PathBuf::from(value),
                            });
                        }
                    };
                    let path = PathBuf::from(value);
                    match state.options.folder_access.validate_directory(&path) {
                        Ok(()) => state.open_folder(path),
                        Err(error) => {
                            state.message =
                                format!("Не удалось выбрать папку {}: {error}", path.display())
                        }
                    }
                }
                KeyCode::Backspace => match editing {
                    GuidedEdit::Name(value)
                    | GuidedEdit::Path(value)
                    | GuidedEdit::FolderName(value)
                    | GuidedEdit::ReplayPath(value)
                    | GuidedEdit::AnalyzeInput(value)
                    | GuidedEdit::AnalyzeOutput { value, .. } => {
                        value.pop();
                    }
                },
                KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => match editing
                {
                    GuidedEdit::Name(value)
                    | GuidedEdit::Path(value)
                    | GuidedEdit::FolderName(value)
                    | GuidedEdit::ReplayPath(value)
                    | GuidedEdit::AnalyzeInput(value)
                    | GuidedEdit::AnalyzeOutput { value, .. } => value.push(c),
                },
                _ => {}
            }
            return None;
        }
        if matches!(key.code, KeyCode::Char('m' | 'M')) {
            if matches!(state.page, GuidedPage::Experiment | GuidedPage::Diagnostics) {
                state.message =
                    "Общее меню недоступно во время эксперимента. Используйте паузу, диагностику или безопасную остановку."
                        .into();
            } else if state.page == GuidedPage::Home {
                self.service = Some(ServiceState {
                    page: ServicePage::Menu,
                    return_context: ReturnContext::Home,
                    selection: 0,
                    settings_snapshot: self.settings.clone(),
                    confirm_unsaved: false,
                });
            } else {
                state.message =
                    "Общее меню доступно с главного экрана. Сначала завершите текущий шаг или вернитесь назад."
                        .into();
            }
            return None;
        }
        if matches!(key.code, KeyCode::Char('?')) && state.page == GuidedPage::Home {
            self.service = Some(ServiceState {
                page: ServicePage::Help,
                return_context: ReturnContext::Home,
                selection: 0,
                settings_snapshot: self.settings.clone(),
                confirm_unsaved: false,
            });
            return None;
        }
        match state.page {
            GuidedPage::Home => match key.code {
                KeyCode::Up => state.library_selection = state.library_selection.saturating_sub(1),
                KeyCode::Down => state.library_selection = (state.library_selection + 1).min(4),
                KeyCode::Enter => match state.library_selection {
                    0 => state.page = GuidedPage::Program,
                    1 => state.page = GuidedPage::HomeLiveSetup,
                    2 => {
                        state.page = GuidedPage::HomeReplayInput;
                        state.open_folder(state.root.clone());
                    }
                    3 => {
                        state.page = GuidedPage::HomeAnalyzeInput;
                        state.open_folder(state.root.clone());
                    }
                    4 => state.page = GuidedPage::HomeDemoSetup,
                    _ => {}
                },
                KeyCode::Esc | KeyCode::Char('q' | 'Q') => return Some(UiAction::Exit),
                _ => {}
            },
            GuidedPage::Program => match key.code {
                KeyCode::Tab | KeyCode::BackTab => {
                    state.focus = match state.focus {
                        GuidedFocus::Library => GuidedFocus::Session,
                        GuidedFocus::Session => GuidedFocus::Library,
                    }
                }
                KeyCode::Up if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                    match state.focus {
                        GuidedFocus::Library => {
                            state.library_selection = state.library_selection.saturating_sub(1)
                        }
                        GuidedFocus::Session => {
                            state.session_selection = state.session_selection.saturating_sub(1)
                        }
                    }
                }
                KeyCode::Down if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                    match state.focus {
                        GuidedFocus::Library => {
                            state.library_selection = (state.library_selection + 1)
                                .min(state.entries.len().saturating_sub(1))
                        }
                        GuidedFocus::Session => {
                            state.session_selection = (state.session_selection + 1)
                                .min(state.queue.len().saturating_sub(1))
                        }
                    }
                }
                KeyCode::Enter if state.focus == GuidedFocus::Library => {
                    if let Some(entry) = state.entries.get(state.library_selection).cloned() {
                        state.queue.add(entry);
                        state.message = "Задание добавлено в программу сессии.".into();
                    }
                }
                KeyCode::Enter if state.focus == GuidedFocus::Session => {
                    if state.queue.is_empty() {
                        state.message = "Чтобы продолжить, добавьте хотя бы одно задание.".into();
                        state.focus = GuidedFocus::Library;
                    } else {
                        state.page = GuidedPage::Saving;
                        state.message.clear();
                    }
                }
                KeyCode::Delete | KeyCode::Backspace | KeyCode::Char('x' | 'X')
                    if state.focus == GuidedFocus::Session =>
                {
                    if !state.queue.is_empty() {
                        state.queue.remove(state.session_selection);
                        state.session_selection = state
                            .session_selection
                            .min(state.queue.len().saturating_sub(1));
                        state.message = "Задание удалено из программы сессии.".into();
                    }
                }
                KeyCode::PageUp | KeyCode::Char('[') | KeyCode::Up
                    if state.focus == GuidedFocus::Session
                        && state.session_selection > 0
                        && (matches!(key.code, KeyCode::PageUp | KeyCode::Char('['))
                            || key.modifiers.contains(KeyModifiers::CONTROL)) =>
                {
                    state
                        .queue
                        .move_item(state.session_selection, state.session_selection - 1);
                    state.session_selection -= 1;
                }
                KeyCode::PageDown | KeyCode::Char(']') | KeyCode::Down
                    if state.focus == GuidedFocus::Session
                        && state.session_selection + 1 < state.queue.len()
                        && (matches!(key.code, KeyCode::PageDown | KeyCode::Char(']'))
                            || key.modifiers.contains(KeyModifiers::CONTROL)) =>
                {
                    state
                        .queue
                        .move_item(state.session_selection, state.session_selection + 1);
                    state.session_selection += 1;
                }
                KeyCode::Right => {
                    if state.queue.is_empty() {
                        state.message = "Добавьте хотя бы одно задание, чтобы продолжить.".into();
                    } else {
                        state.page = GuidedPage::Saving;
                        state.message.clear();
                    }
                }
                KeyCode::Esc | KeyCode::Left => state.page = GuidedPage::Home,
                KeyCode::Char('?') => {
                    state.message = "Библиотека: Enter добавляет задание. В этой сессии: Enter продолжает; Ctrl+↑/↓ или [/] меняют порядок; Backspace/X удаляет.".into();
                }
                _ => {}
            },
            GuidedPage::Saving => match key.code {
                KeyCode::Char('f' | 'F') => {
                    state.page = GuidedPage::FolderPicker;
                    state.open_folder(state.root.clone());
                }
                KeyCode::Char('n' | 'N') => {
                    state.editing = Some(GuidedEdit::Name(state.name.clone()))
                }
                KeyCode::Enter => match experiment::verify_output(&state.root, &state.name) {
                    Ok((root, conflict)) => {
                        state.root = root.parent().unwrap_or(&root).to_path_buf();
                        state.message = if conflict {
                            format!("Папка доступна. Будет создано: {}", root.display())
                        } else {
                            "Папка доступна для записи.".into()
                        };
                        state.page = GuidedPage::Preflight;
                        state.pending = true;
                        state.message = "Подготовка проверки оборудования…".into();
                        return Some(UiAction::StartGuidedSession {
                            selection: Selection {
                                queue: std::mem::take(&mut state.queue),
                                root: state.root.clone(),
                                name: state.name.clone(),
                            },
                        });
                    }
                    Err(error) => state.message = error,
                },
                KeyCode::Esc | KeyCode::Left => state.page = GuidedPage::Program,
                _ => {}
            },
            GuidedPage::FolderPicker => match key.code {
                KeyCode::Up => state.folder_selection = state.folder_selection.saturating_sub(1),
                KeyCode::Down => {
                    state.folder_selection = (state.folder_selection + 1)
                        .min(state.folder_entries.len().saturating_sub(1))
                }
                KeyCode::Enter => {
                    if let Some(path) = state.folder_entries.get(state.folder_selection).cloned() {
                        state.open_folder(path);
                    }
                }
                KeyCode::Backspace => {
                    if let Some(parent) = state.root.parent().map(Path::to_path_buf) {
                        state.open_folder(parent);
                    }
                }
                KeyCode::Char('c' | 'C') => {
                    state.editing = Some(GuidedEdit::FolderName(String::new()));
                }
                KeyCode::Char('p' | 'P') => {
                    state.editing = Some(GuidedEdit::Path(state.root.display().to_string()))
                }
                KeyCode::Char('s' | 'S') => state.page = GuidedPage::Saving,
                KeyCode::Esc => state.page = GuidedPage::Saving,
                _ => {}
            },
            GuidedPage::Preflight => match key.code {
                KeyCode::Enter if !state.pending => {
                    let can_start = state.preflight.as_ref().is_some_and(|snapshot| {
                        matches!(
                            snapshot.readiness,
                            PreflightReadiness::Ready | PreflightReadiness::Warning
                        )
                    });
                    if can_start {
                        state.pending = true;
                        state.message = "Подготовка записи…".into();
                        return Some(UiAction::StartRecording);
                    }
                }
                KeyCode::Char('d' | 'D') if !state.pending => {
                    state.diagnostics_return = GuidedPage::Preflight;
                    state.page = GuidedPage::Diagnostics
                }
                KeyCode::Esc | KeyCode::Left if !state.pending => {
                    state.pending = true;
                    return Some(UiAction::ReturnToSaving);
                }
                _ => {}
            },
            GuidedPage::Experiment => match key.code {
                KeyCode::Char('d' | 'D') => {
                    state.diagnostics_return = GuidedPage::Experiment;
                    state.page = GuidedPage::Diagnostics;
                }
                KeyCode::Char(' ') => return Some(UiAction::PauseResumeExperiment),
                KeyCode::Esc => return Some(UiAction::CancelExperiment),
                _ => {}
            },
            GuidedPage::Diagnostics => match key.code {
                KeyCode::Char('d' | 'D') | KeyCode::Esc => state.page = state.diagnostics_return,
                _ => {}
            },
            GuidedPage::BetweenExperiments => match key.code {
                KeyCode::Enter if !state.pending && state.next_name.is_some() => {
                    state.finish_confirmation = false;
                    state.pending = true;
                    return Some(UiAction::ContinueQueue);
                }
                KeyCode::Char('f' | 'F') if !state.pending => {
                    if state.finish_confirmation {
                        state.pending = true;
                        state.finish_confirmation = false;
                        return Some(UiAction::FinishSession);
                    }
                    state.finish_confirmation = true;
                    state.message = "Нажмите F ещё раз: созданные записи сохранятся, оставшиеся задания не будут запущены.".into();
                }
                KeyCode::Esc => {
                    state.finish_confirmation = false;
                    state.message.clear();
                }
                _ => {}
            },
            GuidedPage::Summary => match key.code {
                KeyCode::Up => state.summary_selection = state.summary_selection.saturating_sub(1),
                KeyCode::Down => {
                    state.summary_selection = (state.summary_selection + 1)
                        .min(state.summary_items.len().saturating_sub(1))
                }
                KeyCode::Char('o' | 'O') if !state.pending => {
                    if state
                        .summary_items
                        .get(state.summary_selection)
                        .and_then(|item| item.recording_path.as_ref())
                        .is_some()
                    {
                        state.pending = true;
                        return Some(UiAction::ReplaySessionItem(state.summary_selection));
                    }
                    state.message = "Запись недоступна".into();
                }
                KeyCode::Char('a' | 'A') if !state.pending => {
                    if state
                        .summary_items
                        .get(state.summary_selection)
                        .and_then(|item| item.recording_path.as_ref())
                        .is_some()
                    {
                        state.pending = true;
                        return Some(UiAction::AnalyzeSessionItem(state.summary_selection));
                    }
                    state.message = "Запись недоступна".into();
                }
                KeyCode::Enter => {
                    self.reset_guided_home();
                    return Some(UiAction::ReturnHome);
                }
                KeyCode::Esc => return Some(UiAction::Exit),
                _ => {}
            },
            GuidedPage::HomeReplayInput | GuidedPage::HomeAnalyzeInput => match key.code {
                KeyCode::Up => state.folder_selection = state.folder_selection.saturating_sub(1),
                KeyCode::Down => {
                    state.folder_selection = (state.folder_selection + 1)
                        .min(state.folder_entries.len().saturating_sub(1))
                }
                KeyCode::Enter => {
                    if let Some(path) = state.folder_entries.get(state.folder_selection).cloned() {
                        state.open_folder(path);
                    }
                }
                KeyCode::Backspace => {
                    if let Some(parent) = state.root.parent().map(Path::to_path_buf) {
                        state.open_folder(parent);
                    }
                }
                KeyCode::Char('p' | 'P') => {
                    state.editing = Some(if state.page == GuidedPage::HomeReplayInput {
                        GuidedEdit::ReplayPath(state.root.display().to_string())
                    } else {
                        GuidedEdit::AnalyzeInput(state.root.display().to_string())
                    });
                }
                KeyCode::Char('s' | 'S') => {
                    if state.page == GuidedPage::HomeReplayInput {
                        return Some(UiAction::LaunchDashboard(DashboardRequest::Replay(
                            state.root.clone(),
                        )));
                    }
                    state.editing = Some(GuidedEdit::AnalyzeOutput {
                        input: state.root.clone(),
                        value: state.root.join("analysis").display().to_string(),
                    });
                }
                KeyCode::Esc => state.page = GuidedPage::Home,
                _ => {}
            },
            GuidedPage::HomeLiveSetup => match key.code {
                KeyCode::Enter | KeyCode::Char('r' | 'R') => {
                    return Some(UiAction::LaunchDashboard(DashboardRequest::Live));
                }
                KeyCode::Esc => state.page = GuidedPage::Home,
                _ => {}
            },
            GuidedPage::HomeDemoSetup => match key.code {
                KeyCode::Enter | KeyCode::Char('r' | 'R') => {
                    return Some(UiAction::LaunchDashboard(DashboardRequest::Demo));
                }
                KeyCode::Esc => state.page = GuidedPage::Home,
                _ => {}
            },
            GuidedPage::AnalysisResult => match key.code {
                KeyCode::Enter | KeyCode::Esc => {
                    state.page = GuidedPage::Home;
                    state.message.clear();
                }
                _ => {}
            },
        }
        None
    }

    fn open_service_menu(&mut self, context: ReturnContext) {
        self.service = Some(ServiceState {
            page: ServicePage::Menu,
            return_context: context,
            selection: 0,
            settings_snapshot: self.settings.clone(),
            confirm_unsaved: false,
        });
    }

    fn open_dashboard_service_menu(&mut self, status: &RuntimeStatus) {
        if status.recording_active || self.experiment.is_some() {
            self.message = "Общее меню недоступно во время активной записи или эксперимента. Сначала выполните безопасную остановку.".into();
            return;
        }
        self.open_service_menu(ReturnContext::Dashboard {
            mode: self.dashboard_mode,
        });
    }

    fn service_key(
        &mut self,
        key: KeyEvent,
        status: &RuntimeStatus,
        tx: &SyncSender<Command>,
        config: &Config,
    ) -> Option<UiAction> {
        if key.kind != KeyEventKind::Press {
            return None;
        }
        let plugin_selected = self.selected_plugin().is_some();
        let Some(service) = &mut self.service else {
            return None;
        };
        if service.confirm_unsaved {
            match key.code {
                KeyCode::Char('s' | 'S') => match self.settings.save(&self.settings_path) {
                    Ok(()) => {
                        self.dirty = false;
                        service.settings_snapshot = self.settings.clone();
                        service.confirm_unsaved = false;
                        service.page = ServicePage::Menu;
                        self.message =
                            format!("Настройки сохранены: {}", self.settings_path.display());
                    }
                    Err(error) => {
                        service.confirm_unsaved = false;
                        self.message = error;
                    }
                },
                KeyCode::Char('d' | 'D') => {
                    self.settings = service.settings_snapshot.clone();
                    if !self.directory_locked {
                        self.directory = self
                            .settings
                            .storage
                            .directory
                            .clone()
                            .unwrap_or_else(|| self.experiment_directory.clone());
                    }
                    self.session.name = self
                        .settings
                        .storage
                        .session_name
                        .clone()
                        .unwrap_or_else(|| self.experiment_session_name.clone());
                    self.dirty = false;
                    service.confirm_unsaved = false;
                    service.page = ServicePage::Menu;
                    self.message = "Несохранённые изменения отменены".into();
                }
                KeyCode::Esc | KeyCode::Char('o' | 'O') => {
                    service.confirm_unsaved = false;
                }
                _ => {}
            }
            return None;
        }
        match service.page {
            ServicePage::Menu => match key.code {
                KeyCode::Up => service.selection = service.selection.saturating_sub(1),
                KeyCode::Down => service.selection = (service.selection + 1).min(4),
                KeyCode::Enter => match service.selection {
                    0 => {
                        service.settings_snapshot = self.settings.clone();
                        service.page = ServicePage::Settings;
                    }
                    1 => service.page = ServicePage::Plugins,
                    2 => service.page = ServicePage::Help,
                    3 => service.page = ServicePage::About,
                    4 => return Some(UiAction::Exit),
                    _ => {}
                },
                KeyCode::Esc | KeyCode::Char('m' | 'M') => self.service = None,
                KeyCode::Char('?') => service.page = ServicePage::Help,
                _ => {}
            },
            ServicePage::Settings => {
                let field = FIELDS[self.selection];
                let previous = self.settings.clone();
                match key.code {
                    KeyCode::Up => self.selection = field.navigate(-1),
                    KeyCode::Down => self.selection = field.navigate(1),
                    KeyCode::Char('[') | KeyCode::PageUp => {
                        self.selection = field.next_category(-1)
                    }
                    KeyCode::Char(']') | KeyCode::PageDown => {
                        self.selection = field.next_category(1)
                    }
                    KeyCode::Left => field.adjust(&mut self.settings, -1),
                    KeyCode::Right | KeyCode::Char(' ') => field.adjust(&mut self.settings, 1),
                    KeyCode::Enter => {
                        if field == Field::Reset {
                            self.overlay = Some(Overlay::Reset);
                        } else if field.group() == 5 {
                            self.overlay = Some(Overlay::Details(field));
                        } else if field.text() {
                            self.overlay = Some(Overlay::Edit(
                                EditTarget::Setting(field),
                                field.value(&self.settings, config),
                            ));
                        } else {
                            field.adjust(&mut self.settings, 1);
                        }
                    }
                    KeyCode::Char('s' | 'S') => match self.settings.save(&self.settings_path) {
                        Ok(()) => {
                            self.dirty = false;
                            service.settings_snapshot = self.settings.clone();
                            self.message =
                                format!("Настройки сохранены: {}", self.settings_path.display());
                        }
                        Err(error) => self.message = error,
                    },
                    KeyCode::Char('r' | 'R') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                        self.overlay = Some(Overlay::Reset)
                    }
                    KeyCode::Char('r' | 'R') => self.settings.reset_group(field.group()),
                    KeyCode::Esc => {
                        if self.settings != service.settings_snapshot {
                            service.confirm_unsaved = true;
                        } else {
                            service.page = ServicePage::Menu;
                        }
                    }
                    KeyCode::Char('?') => service.page = ServicePage::Help,
                    _ => {}
                }
                if previous != self.settings {
                    self.apply_settings(&previous);
                }
            }
            ServicePage::Plugins => match key.code {
                KeyCode::Up => self.move_plugin_selection(-1),
                KeyCode::Down => self.move_plugin_selection(1),
                KeyCode::Char('r' | 'R') => self.refresh_plugins(),
                KeyCode::Char('/') => {
                    self.overlay = Some(Overlay::Edit(
                        EditTarget::PluginFilter,
                        self.plugin_filter.clone(),
                    ));
                }
                KeyCode::Char('a' | 'A') => {
                    self.overlay = Some(Overlay::Edit(EditTarget::PluginPath, String::new()));
                }
                KeyCode::Enter if plugin_selected => {
                    self.overlay = Some(Overlay::PluginDetails);
                }
                KeyCode::Char(' ') => self.toggle_plugin(),
                KeyCode::Char('x' | 'X') => self.remove_plugin(),
                KeyCode::Esc => service.page = ServicePage::Menu,
                KeyCode::Char('?') => service.page = ServicePage::Help,
                _ => {}
            },
            ServicePage::Help | ServicePage::About => match key.code {
                KeyCode::Esc | KeyCode::Enter => service.page = ServicePage::Menu,
                _ => {}
            },
        }
        let _ = status;
        let _ = tx;
        None
    }
    fn selected(&self, i: usize) -> bool {
        self.settings.waveform.channels == 0 || self.settings.waveform.channels == i + 1
    }
    fn request_quit(&mut self, status: &RuntimeStatus) -> bool {
        if status.recording_active || self.record_requested || self.settings.general.confirm_exit {
            self.overlay = Some(Overlay::Quit);
            false
        } else {
            true
        }
    }
    fn send(&mut self, tx: &SyncSender<Command>, cmd: Command) {
        if let Err(e) = tx.try_send(cmd) {
            self.message = format!("Command rejected: {e}");
            self.record_requested = false;
        }
    }
    fn notice_status(&mut self, status: &RuntimeStatus) {
        if status.finished && !self.source_finished_seen {
            self.source_finished_seen = true;
            self.spectrum = None;
            self.bands.clear();
            self.band_history.break_line();
        }
        if status.recording_active || status.finished {
            self.record_requested = false;
        }
        if let Some(e) = status
            .events
            .iter()
            .filter(|e| matches!(e.kind.as_str(), "Marker" | "RecordingError"))
            .last()
        {
            let key = (e.timestamp_ns, e.kind.clone(), e.text.clone());
            if self.last_event.as_ref() != Some(&key) {
                if e.kind == "Marker" {
                    self.message = format!("Marker saved: {}", e.text);
                } else if e.kind == "RecordingError" {
                    self.record_requested = false;
                    self.message = e.text.clone();
                }
                self.last_event = Some(key);
            }
        }
        if let Some(summary) = &status.recording_summary {
            let key = (summary.path.clone(), summary.duration_ns);
            if self.seen_summary.as_ref() != Some(&key) {
                self.seen_summary = Some(key);
                if self.settings.storage.show_summary && self.overlay.is_none() {
                    self.overlay = Some(Overlay::Summary(summary.clone()));
                }
            }
        }
    }
    fn recording(&mut self, tx: &SyncSender<Command>, status: &RuntimeStatus) {
        if status.finished {
            self.message = "Source finished. Restart LEMON for a new connection.".into();
            return;
        }
        if status.recording_active {
            self.send(tx, Command::ToggleRecording);
        } else if !self.record_requested {
            self.record_requested = true;
            self.send(
                tx,
                Command::StartRecording(RecordingRequest {
                    session: self.session.clone(),
                    directory: self.directory.clone(),
                    create_directory: self.settings.storage.create_directory,
                }),
            );
        }
    }
    fn apply_settings(&mut self, previous: &Settings) {
        self.dirty = true;
        if !self.directory_locked && previous.storage.directory != self.settings.storage.directory {
            self.directory = self
                .settings
                .storage
                .directory
                .clone()
                .unwrap_or_else(|| self.experiment_directory.clone());
        }
        if previous.storage.session_name != self.settings.storage.session_name {
            self.session.name = self
                .settings
                .storage
                .session_name
                .clone()
                .unwrap_or_else(|| self.experiment_session_name.clone());
        }
        if let Some(time) = self.band_history.latest_time() {
            self.band_history
                .trim(time, self.settings.spectral.history_seconds);
        }
    }
    fn edit_value(&self, index: usize) -> String {
        match index {
            0 => self.session.name.clone(),
            1 => self.session.user_id.clone(),
            2 | 3 => self
                .session
                .electrodes
                .get(index - 2)
                .cloned()
                .unwrap_or_default(),
            4 => self.session.notes.clone(),
            _ => self.directory.clone(),
        }
    }
    fn save_edit(
        &mut self,
        target: EditTarget,
        text: String,
        status: &RuntimeStatus,
        tx: &SyncSender<Command>,
    ) -> Result<()> {
        match target {
            EditTarget::Setting(field) => {
                let previous = self.settings.clone();
                field.set(&mut self.settings, &text)?;
                self.apply_settings(&previous);
            }
            EditTarget::Marker => {
                if text.trim().is_empty() {
                    return Err("Marker cannot be empty".into());
                }
                self.send(tx, Command::Marker(text));
                self.message = "Saving marker...".into();
            }
            EditTarget::PluginPath => {
                let mut platform = plugins::Platform::open(&self.plugin_registry_path)
                    .map_err(|e| e.to_string())?;
                platform.add(text.trim()).map_err(|e| e.to_string())?;
                self.plugins = platform.list();
                self.plugin_selection = self.plugins.len().saturating_sub(1);
                self.ensure_visible_plugin_selection();
                self.message = "Плагин добавлен в реестр; код плагина не запускался".into();
            }
            EditTarget::PluginFilter => {
                self.plugin_filter = text;
                self.ensure_visible_plugin_selection();
            }
            EditTarget::Session(index) => {
                if status.recording_active || self.record_requested {
                    return Err("Session fields are locked while recording".into());
                }
                if text.len() > if index >= 4 { 4096 } else { 256 } {
                    return Err("Value is too long".into());
                }
                if matches!(index, 0 | 5) && text.trim().is_empty() {
                    return Err("Name and directory cannot be empty".into());
                }
                match index {
                    0 => self.session.name = text,
                    1 => self.session.user_id = text,
                    2 | 3 => {
                        self.session.electrodes.resize(2, String::new());
                        self.session.electrodes[index - 2] = text;
                    }
                    4 => self.session.notes = text,
                    _ => self.directory = text,
                }
            }
        }
        Ok(())
    }
    fn key(
        &mut self,
        key: KeyEvent,
        status: &RuntimeStatus,
        tx: &SyncSender<Command>,
        config: &Config,
    ) -> bool {
        if key.kind != KeyEventKind::Press {
            return false;
        }
        if let Some(overlay) = self.overlay.take() {
            match overlay {
                Overlay::Details(field) => {
                    if !matches!(key.code, KeyCode::Esc | KeyCode::Enter) {
                        self.overlay = Some(Overlay::Details(field));
                    }
                }
                Overlay::PluginDetails => {
                    if !matches!(key.code, KeyCode::Esc | KeyCode::Enter) {
                        self.overlay = Some(Overlay::PluginDetails);
                    }
                }
                Overlay::Help => {
                    if !matches!(key.code, KeyCode::Esc | KeyCode::Char('?')) {
                        self.overlay = Some(Overlay::Help);
                    }
                }
                Overlay::Quit => match key.code {
                    KeyCode::Char('y' | 'Y') => return true,
                    KeyCode::Char('n' | 'N') | KeyCode::Esc => {}
                    _ => self.overlay = Some(Overlay::Quit),
                },
                Overlay::ExperimentCancel => match key.code {
                    KeyCode::Char('y' | 'Y') => {
                        if let Some(experiment) = &self.experiment {
                            let _ = experiment
                                .commands
                                .try_send(experiment::Control::Cancel("cancelled from TUI".into()));
                        }
                    }
                    KeyCode::Char('n' | 'N') | KeyCode::Esc => {}
                    _ => self.overlay = Some(Overlay::ExperimentCancel),
                },
                Overlay::Reset => {
                    if matches!(key.code, KeyCode::Char('y' | 'Y')) {
                        let previous = self.settings.clone();
                        self.settings = Settings::default();
                        self.apply_settings(&previous);
                    } else if !matches!(key.code, KeyCode::Char('n' | 'N') | KeyCode::Esc) {
                        self.overlay = Some(Overlay::Reset);
                    }
                }
                Overlay::Summary(summary) => {
                    if !matches!(key.code, KeyCode::Esc | KeyCode::Enter) {
                        self.overlay = Some(Overlay::Summary(summary));
                    }
                }
                Overlay::Edit(target, mut text) => match key.code {
                    KeyCode::Esc => {}
                    KeyCode::Enter => {
                        if let Err(e) = self.save_edit(target.clone(), text.clone(), status, tx) {
                            self.message = e;
                            self.overlay = Some(Overlay::Edit(target, text));
                        }
                    }
                    KeyCode::Backspace => {
                        text.pop();
                        self.overlay = Some(Overlay::Edit(target, text));
                    }
                    KeyCode::Char(c)
                        if !key.modifiers.contains(KeyModifiers::CONTROL) && text.len() < 4096 =>
                    {
                        text.push(c);
                        self.overlay = Some(Overlay::Edit(target, text));
                    }
                    _ => self.overlay = Some(Overlay::Edit(target, text)),
                },
            }
            return false;
        }
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            return self.request_quit(status);
        }
        if self.page == 5 {
            let field = FIELDS[self.selection];
            let previous = self.settings.clone();
            match key.code {
                KeyCode::Up => self.selection = field.navigate(-1),
                KeyCode::Down => self.selection = field.navigate(1),
                KeyCode::Char('[') | KeyCode::PageUp => self.selection = field.next_category(-1),
                KeyCode::Char(']') | KeyCode::PageDown => self.selection = field.next_category(1),
                KeyCode::Left => field.adjust(&mut self.settings, -1),
                KeyCode::Right | KeyCode::Char(' ') => field.adjust(&mut self.settings, 1),
                KeyCode::Enter => {
                    if field == Field::Reset {
                        self.overlay = Some(Overlay::Reset);
                    } else if field.group() == 5 {
                        self.overlay = Some(Overlay::Details(field));
                    } else if field.text() {
                        self.overlay = Some(Overlay::Edit(
                            EditTarget::Setting(field),
                            field.value(&self.settings, config),
                        ));
                    } else {
                        field.adjust(&mut self.settings, 1);
                    }
                }
                KeyCode::Char('s' | 'S') => match self.settings.save(&self.settings_path) {
                    Ok(()) => {
                        self.dirty = false;
                        self.message = format!("Settings saved: {}", self.settings_path.display());
                    }
                    Err(e) => self.message = e,
                },
                KeyCode::Char('r' | 'R') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    self.overlay = Some(Overlay::Reset)
                }
                KeyCode::Char('r' | 'R') => self.settings.reset_group(field.group()),
                _ => return self.global_key(key, status, tx, config),
            }
            if previous != self.settings {
                self.apply_settings(&previous);
            }
            return false;
        }
        if self.page == 6 {
            match key.code {
                KeyCode::Up => self.plugin_selection = self.plugin_selection.saturating_sub(1),
                KeyCode::Down => {
                    self.plugin_selection =
                        (self.plugin_selection + 1).min(self.plugins.len().saturating_sub(1))
                }
                KeyCode::Char('r' | 'R') => self.refresh_plugins(),
                KeyCode::Char('a' | 'A') => {
                    self.overlay = Some(Overlay::Edit(EditTarget::PluginPath, String::new()))
                }
                KeyCode::Enter => {
                    if !self.plugins.is_empty() {
                        self.overlay = Some(Overlay::PluginDetails);
                    }
                }
                KeyCode::Char(' ') => self.toggle_plugin(),
                KeyCode::Char('x' | 'X') => self.remove_plugin(),
                _ => return self.global_key(key, status, tx, config),
            }
            return false;
        }
        if self.page == 7 {
            if let Some(experiment) = &self.experiment {
                match key.code {
                    KeyCode::Enter => {
                        let _ = experiment.commands.try_send(experiment::Control::Start);
                    }
                    KeyCode::Char(' ') => {
                        let _ = experiment
                            .commands
                            .try_send(experiment::Control::PauseResume);
                    }
                    KeyCode::Esc => self.overlay = Some(Overlay::ExperimentCancel),
                    _ => return self.global_key(key, status, tx, config),
                }
                return false;
            }
            return self.global_key(key, status, tx, config);
        }
        if self.page == 4 {
            match key.code {
                KeyCode::Up => {
                    self.session_selection = self.session_selection.saturating_sub(1);
                    return false;
                }
                KeyCode::Down => {
                    self.session_selection = (self.session_selection + 1).min(5);
                    return false;
                }
                KeyCode::Enter => {
                    if status.recording_active || self.record_requested {
                        self.message = "Session fields are locked while recording".into();
                    } else {
                        self.overlay = Some(Overlay::Edit(
                            EditTarget::Session(self.session_selection),
                            self.edit_value(self.session_selection),
                        ));
                    }
                    return false;
                }
                _ => {}
            }
        }
        self.global_key(key, status, tx, config)
    }
    fn global_key(
        &mut self,
        key: KeyEvent,
        status: &RuntimeStatus,
        tx: &SyncSender<Command>,
        config: &Config,
    ) -> bool {
        match key.code {
            KeyCode::Char('d' | 'D') if self.experiment.is_some() => {
                self.page = if self.page == 7 { 1 } else { 7 }
            }
            KeyCode::Char('q' | 'Q') | KeyCode::Esc => return self.request_quit(status),
            KeyCode::Char('?') => self.overlay = Some(Overlay::Help),
            KeyCode::Char('6') if self.replay_panel.is_some() => self.page = 5,
            KeyCode::Char('k' | 'K' | 'w' | 'W')
                if self.page == 5 && self.replay_panel.is_some() =>
            {
                if let Some(panel) = &self.replay_panel {
                    let _ = panel
                        .toggle
                        .try_send(matches!(key.code, KeyCode::Char('w' | 'W')));
                }
            }
            KeyCode::Tab => {
                self.page = match (self.page, self.experiment.is_some()) {
                    (0..=3, _) => self.page + 1,
                    (4, true) => 7,
                    (4, false) if self.replay_panel.is_some() => 5,
                    _ => 0,
                }
            }
            KeyCode::BackTab => {
                self.page = match (self.page, self.experiment.is_some()) {
                    (1..=4, _) => self.page - 1,
                    (5 | 7, _) => 4,
                    (0, _) if self.replay_panel.is_some() => 5,
                    (_, true) => 7,
                    _ => 4,
                }
            }
            KeyCode::Char(c @ '1'..='5') => self.page = c as usize - '1' as usize,
            KeyCode::Char('8') if self.experiment.is_some() => self.page = 7,
            KeyCode::Char('r' | 'R') if self.experiment.is_none() => self.recording(tx, status),
            KeyCode::Char('m' | 'M') => {
                if status.recording_active {
                    self.overlay = Some(Overlay::Edit(EditTarget::Marker, String::new()));
                } else {
                    self.message = "Start recording before adding a marker".into();
                }
            }
            KeyCode::Char('d' | 'D') if self.page == 0 => self.send(tx, Command::Disconnect),
            KeyCode::Char(' ') => {
                self.paused = !self.paused;
                if !self.paused {
                    for history in &mut self.history {
                        history.break_line();
                    }
                    self.band_history.break_line();
                    self.spectrum = None;
                    self.bands.clear();
                }
            }
            KeyCode::Char('v' | 'V') if self.page == 1 => {
                self.settings.waveform.mode = match self.settings.waveform.mode {
                    WaveMode::Raw => WaveMode::Filtered,
                    WaveMode::Filtered => WaveMode::Both,
                    WaveMode::Both => WaveMode::Raw,
                };
                self.dirty = true;
            }
            KeyCode::Char('g' | 'G') if self.page == 1 => {
                Field::WaveStyle.adjust(&mut self.settings, 1);
                self.dirty = true;
            }
            KeyCode::Char('c' | 'C') if matches!(self.page, 1..=3) => {
                self.settings.waveform.channels =
                    (self.settings.waveform.channels + 1) % (config.source.channels + 1);
                self.dirty = true;
            }
            KeyCode::Char('a' | 'A') if self.page == 1 => {
                self.settings.waveform.auto_scale = !self.settings.waveform.auto_scale;
                self.dirty = true;
            }
            KeyCode::Char('p' | 'P') if self.page == 3 => {
                Field::Power.adjust(&mut self.settings, 1);
                self.dirty = true;
            }
            KeyCode::Char('+') | KeyCode::Char('=') if self.page == 1 => {
                self.settings.waveform.seconds = (self.settings.waveform.seconds + 1.).min(10.);
                self.dirty = true;
            }
            KeyCode::Char('-') if self.page == 1 => {
                self.settings.waveform.seconds = (self.settings.waveform.seconds - 1.).max(1.);
                self.dirty = true;
            }
            _ => {}
        }
        false
    }
    fn refresh_plugins(&mut self) {
        let selected_id = self
            .plugins
            .get(self.plugin_selection)
            .map(|plugin| plugin.id.clone());
        match plugins::Platform::open(&self.plugin_registry_path) {
            Ok(platform) => {
                self.plugins = platform.list();
                self.plugin_selection = selected_id
                    .and_then(|id| self.plugins.iter().position(|plugin| plugin.id == id))
                    .unwrap_or_else(|| {
                        self.plugin_selection
                            .min(self.plugins.len().saturating_sub(1))
                    });
                self.ensure_visible_plugin_selection();
                self.message = "Состояния плагинов обновлены; код плагинов не запускался".into();
            }
            Err(e) => self.message = e.to_string(),
        }
    }
    fn toggle_plugin(&mut self) {
        let Some(item) = self.selected_plugin() else {
            return;
        };
        let id = item.id.clone();
        let enabled = !item.enabled;
        match plugins::Platform::open(&self.plugin_registry_path)
            .and_then(|mut p| p.set_enabled(&id, enabled))
        {
            Ok(_) => self.refresh_plugins(),
            Err(e) => self.message = e.to_string(),
        }
    }
    fn remove_plugin(&mut self) {
        let Some(item) = self.selected_plugin() else {
            return;
        };
        let id = item.id.clone();
        match plugins::Platform::open(&self.plugin_registry_path).and_then(|mut p| p.remove(&id)) {
            Ok(()) => {
                self.refresh_plugins();
                self.message = format!("Плагин {id} удалён из реестра; файлы не удалялись");
            }
            Err(e) => self.message = e.to_string(),
        }
    }

    fn filtered_plugin_indices(&self) -> Vec<usize> {
        let filter = self.plugin_filter.trim().to_lowercase();
        self.plugins
            .iter()
            .enumerate()
            .filter(|(_, plugin)| filter.is_empty() || plugin_name_matches(plugin, &filter))
            .map(|(index, _)| index)
            .collect()
    }

    fn selected_plugin(&self) -> Option<&plugins::PluginInfo> {
        self.filtered_plugin_indices()
            .contains(&self.plugin_selection)
            .then(|| self.plugins.get(self.plugin_selection))
            .flatten()
    }

    fn ensure_visible_plugin_selection(&mut self) {
        let visible = self.filtered_plugin_indices();
        if !visible.contains(&self.plugin_selection) {
            self.plugin_selection = visible.first().copied().unwrap_or(0);
        }
    }

    fn move_plugin_selection(&mut self, direction: i8) {
        let visible = self.filtered_plugin_indices();
        let Some(position) = visible
            .iter()
            .position(|index| *index == self.plugin_selection)
        else {
            self.plugin_selection = visible.first().copied().unwrap_or(0);
            return;
        };
        let next = if direction.is_negative() {
            position.saturating_sub(1)
        } else {
            (position + 1).min(visible.len().saturating_sub(1))
        };
        self.plugin_selection = visible[next];
    }
}

fn plugin_name_matches(plugin: &plugins::PluginInfo, filter: &str) -> bool {
    plugin.id.to_lowercase().contains(filter)
        || plugin
            .manifest
            .as_ref()
            .is_some_and(|manifest| manifest.display_name.to_lowercase().contains(filter))
}

pub fn run(
    config: &Config,
    ports: &[String],
    subscription: Subscription<ProcessedSignalBlock>,
    commands: SyncSender<Command>,
    status: Arc<Mutex<RuntimeStatus>>,
    stop: Arc<AtomicBool>,
    options: UiOptions,
) -> Result<UiExit> {
    if !io::stdout().is_terminal() || !io::stdin().is_terminal() {
        return Err("TUI requires a terminal; use lemon demo --headless --duration 10".into());
    }
    let plan = options.presentation.plan();
    let _panic_hook_guard = PanicHookGuard::install(plan);
    let _terminal_guard = enter_terminal(plan)?;
    let mut terminal =
        Terminal::new(CrosstermBackend::new(io::stdout())).map_err(|e| e.to_string())?;
    let interrupt = options.interrupt.clone();
    let mut view = View::new(config, options);
    let managed_session = view
        .experiment
        .as_ref()
        .is_some_and(|ui| ui.managed_session);
    let mut redraw = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        if let Some(events) = view.guided.as_ref().map(|guided| {
            let mut events = Vec::new();
            if let Ok(receiver) = guided.options.bridge.events.lock() {
                while let Ok(event) = receiver.try_recv() {
                    events.push(event);
                }
            }
            events
        }) {
            for event in events {
                view.apply_app_event(event);
            }
        }
        if view.guided.is_none()
            && view.experiment.as_ref().is_some_and(|ui| {
                ui.managed_session
                    && matches!(
                        ui.snapshot.lock().unwrap_or_else(|p| p.into_inner()).status,
                        experiment::Status::Completed
                            | experiment::Status::Cancelled
                            | experiment::Status::Failed
                    )
            })
        {
            break;
        }
        for _ in 0..128 {
            match subscription.try_recv() {
                Ok(b) => view.accept(b),
                Err(_) => break,
            }
        }
        let snapshot = status
            .lock()
            .map_err(|_| "runtime status poisoned")?
            .clone();
        view.notice_status(&snapshot);
        if interrupt.swap(false, Ordering::Relaxed) && view.request_quit(&snapshot) {
            if !managed_session {
                stop.store(true, Ordering::Relaxed);
            }
            break;
        }
        if redraw.elapsed() >= Duration::from_secs_f64(1. / view.settings.general.fps as f64) {
            terminal
                .draw(|f| {
                    render::draw(
                        f,
                        config,
                        ports,
                        &view,
                        &snapshot,
                        subscription.dropped_count(),
                    )
                })
                .map_err(|e| e.to_string())?;
            redraw = Instant::now();
        }
        if event::poll(Duration::from_millis(10)).map_err(|e| e.to_string())? {
            if let TerminalEvent::Key(key) = event::read().map_err(|e| e.to_string())? {
                let action = if view.service.is_some() {
                    if view.overlay.is_some() {
                        if view.key(key, &snapshot, &commands, config) {
                            Some(UiAction::Exit)
                        } else {
                            None
                        }
                    } else {
                        view.service_key(key, &snapshot, &commands, config)
                    }
                } else if view.guided.is_some() {
                    view.guided_key(key)
                } else if matches!(key.code, KeyCode::Char('m' | 'M'))
                    && key.kind == KeyEventKind::Press
                {
                    view.open_dashboard_service_menu(&snapshot);
                    None
                } else if matches!(key.code, KeyCode::Char('?')) && key.kind == KeyEventKind::Press
                {
                    view.service = Some(ServiceState {
                        page: ServicePage::Help,
                        return_context: ReturnContext::Dashboard {
                            mode: view.dashboard_mode,
                        },
                        selection: 0,
                        settings_snapshot: view.settings.clone(),
                        confirm_unsaved: false,
                    });
                    None
                } else if matches!(key.code, KeyCode::Esc)
                    && key.kind == KeyEventKind::Press
                    && view.return_to_home
                    && !snapshot.recording_active
                    && view.experiment.is_none()
                {
                    Some(UiAction::ReturnHome)
                } else if view.key(key, &snapshot, &commands, config) {
                    Some(UiAction::Exit)
                } else {
                    None
                };
                if let Some(action) = action {
                    if view.guided.is_some()
                        && !matches!(action, UiAction::Exit | UiAction::LaunchDashboard(_))
                    {
                        let sender = view
                            .guided
                            .as_ref()
                            .map(|guided| guided.options.bridge.actions.clone());
                        if let Some(sender) = sender {
                            if let Err(error) = sender.try_send(action) {
                                if let Some(guided) = &mut view.guided {
                                    guided.pending = false;
                                    guided.message = format!("Действие не принято: {error}");
                                }
                            }
                        }
                        continue;
                    }
                    if !managed_session {
                        stop.store(true, Ordering::Relaxed);
                    }
                    return Ok(UiExit {
                        settings: view.settings,
                        action,
                    });
                }
            }
        }
    }
    Ok(UiExit {
        settings: view.settings,
        action: UiAction::Exit,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    static PANIC_HOOK_TEST_LOCK: Mutex<()> = Mutex::new(());

    fn guided_bridge() -> GuidedBridge {
        let (actions, _action_rx) = std::sync::mpsc::sync_channel(8);
        let (_event_tx, events) = std::sync::mpsc::sync_channel(8);
        GuidedBridge {
            actions,
            events: Arc::new(Mutex::new(events)),
        }
    }

    struct DeniedFolderAccess;

    impl FolderAccess for DeniedFolderAccess {
        fn directories(&self, _root: &Path) -> Result<Vec<PathBuf>> {
            Err("permission denied".into())
        }

        fn create_directory(&self, _root: &Path, _name: &str) -> Result<PathBuf> {
            Err("permission denied".into())
        }

        fn validate_directory(&self, _path: &Path) -> Result<()> {
            Err("permission denied".into())
        }
    }

    struct RecordingFolderAccess {
        created: Arc<Mutex<Vec<PathBuf>>>,
    }

    impl FolderAccess for RecordingFolderAccess {
        fn directories(&self, _root: &Path) -> Result<Vec<PathBuf>> {
            Ok(Vec::new())
        }

        fn create_directory(&self, root: &Path, name: &str) -> Result<PathBuf> {
            experiment::validate_name(name)?;
            let path = root.join(name);
            self.created
                .lock()
                .map_err(|_| "created paths poisoned".to_string())?
                .push(path.clone());
            Ok(path)
        }

        fn validate_directory(&self, _path: &Path) -> Result<()> {
            Ok(())
        }
    }

    #[test]
    fn folder_access_error_remains_visible_and_preserves_current_folder() {
        let original = PathBuf::from("/previous");
        let existing_entry = original.join("child");
        let mut state = GuidedState {
            page: GuidedPage::FolderPicker,
            options: GuidedOptions {
                protocols_directory: PathBuf::from("unused"),
                output_root: original.clone(),
                demo: false,
                configuration: ActiveConfigurationOwned {
                    file: "config.json".into(),
                    source: "serial".into(),
                    ports: vec![],
                    channels: vec![],
                    sample_rate_hz: 250.0,
                    sample_rate_source: "config JSON".into(),
                    sample_rate_base_hz: 250.0,
                },
                folder_access: Arc::new(DeniedFolderAccess),
                bridge: guided_bridge(),
                dashboard_resume: None,
            },
            entries: vec![],
            warnings: vec![],
            queue: experiment::Queue::default(),
            library_selection: 0,
            session_selection: 0,
            focus: GuidedFocus::Library,
            root: original.clone(),
            name: "session".into(),
            folder_selection: 0,
            folder_entries: vec![existing_entry.clone()],
            message: String::new(),
            editing: None,
            active_run_id: None,
            pending: false,
            preflight: None,
            experiment: None,
            recording_active: false,
            runtime_rate_hz: 0.0,
            runtime_lost: 0,
            runtime_errors: 0,
            runtime_ranges: Vec::new(),
            completed_item: None,
            next_name: None,
            summary_directory: None,
            summary_items: Vec::new(),
            summary_selection: 0,
            diagnostics_return: GuidedPage::Experiment,
            replay_active: false,
            finish_confirmation: false,
            analysis_result: None,
        };

        state.open_folder(PathBuf::from("/denied"));

        assert_eq!(state.root, original);
        assert_eq!(state.folder_entries, vec![existing_entry]);
        assert!(state.message.contains("/denied"));
        assert!(state.message.contains("permission denied"));
    }

    #[test]
    fn folder_creation_uses_modal_name_instead_of_generated_name() {
        let created = Arc::new(Mutex::new(Vec::new()));
        let root = PathBuf::from("/recordings");
        let mut view = View::new(
            &Config::default(),
            UiOptions {
                settings: Settings::default(),
                settings_path: PathBuf::from("unused-settings.json"),
                interrupt: Arc::new(AtomicBool::new(false)),
                data_directory_locked: false,
                experiment_directory: "unused".into(),
                experiment_session_name: "session".into(),
                plugin_registry_path: PathBuf::from("unused-plugins.json"),
                experiment: None,
                presentation: TerminalPresentation::Inline,
                guided: Some(GuidedOptions {
                    protocols_directory: PathBuf::from("unused-protocols"),
                    output_root: root.clone(),
                    demo: true,
                    configuration: ActiveConfigurationOwned {
                        file: "config.json".into(),
                        source: "synthetic".into(),
                        ports: vec![],
                        channels: vec!["A0".into()],
                        sample_rate_hz: 250.0,
                        sample_rate_source: "значение по умолчанию".into(),
                        sample_rate_base_hz: 250.0,
                    },
                    folder_access: Arc::new(RecordingFolderAccess {
                        created: Arc::clone(&created),
                    }),
                    bridge: guided_bridge(),
                    dashboard_resume: None,
                }),
                sample_rate_source: "значение по умолчанию".into(),
                sample_rate_base_hz: 250.0,
                return_to_home: false,
                replay_panel: None,
            },
        );
        let state = view.guided.as_mut().expect("guided state");
        state.page = GuidedPage::FolderPicker;
        state.editing = Some(GuidedEdit::FolderName("participant-01".into()));

        view.guided_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));

        assert_eq!(
            *created.lock().expect("created paths"),
            vec![root.join("participant-01")]
        );
        assert!(view
            .guided
            .as_ref()
            .expect("guided state")
            .message
            .contains("participant-01"));
    }

    fn guided_view() -> View {
        View::new(
            &Config::default(),
            UiOptions {
                settings: Settings::default(),
                settings_path: PathBuf::from("unused-settings.json"),
                interrupt: Arc::new(AtomicBool::new(false)),
                data_directory_locked: false,
                experiment_directory: "recordings".into(),
                experiment_session_name: "session".into(),
                plugin_registry_path: PathBuf::from("unused-plugins.json"),
                experiment: None,
                presentation: TerminalPresentation::Inline,
                guided: Some(GuidedOptions {
                    protocols_directory: PathBuf::from("unused-protocols"),
                    output_root: PathBuf::from("recordings"),
                    demo: true,
                    configuration: ActiveConfigurationOwned {
                        file: "config.json".into(),
                        source: "synthetic".into(),
                        ports: Vec::new(),
                        channels: vec!["A0".into()],
                        sample_rate_hz: 250.0,
                        sample_rate_source: "значение по умолчанию".into(),
                        sample_rate_base_hz: 250.0,
                    },
                    folder_access: Arc::new(RecordingFolderAccess {
                        created: Arc::new(Mutex::new(Vec::new())),
                    }),
                    bridge: guided_bridge(),
                    dashboard_resume: None,
                }),
                sample_rate_source: "значение по умолчанию".into(),
                sample_rate_base_hz: 250.0,
                return_to_home: false,
                replay_panel: None,
            },
        )
    }

    fn experiment_snapshot(status: experiment::Status) -> experiment::Snapshot {
        experiment::Snapshot {
            protocol_id: "test".into(),
            display_name: "Тест".into(),
            status,
            trial_number: Some(3),
            total_trials: 10,
            condition: Some("test-condition".into()),
            label: Some("Представляйте движение".into()),
            phase_remaining_ns: 8_000_000_000,
        }
    }

    #[test]
    fn stale_runtime_generation_cannot_replace_recording_state() {
        let mut view = guided_view();
        view.apply_app_event(AppEvent::PreflightStarted { run_id: 1 });
        view.apply_app_event(AppEvent::ExperimentStarted {
            run_id: 2,
            snapshot: experiment_snapshot(experiment::Status::Task),
        });
        view.apply_app_event(AppEvent::PreflightSnapshot(PreflightSnapshot {
            run_id: 1,
            readiness: PreflightReadiness::Critical,
            source: "stale".into(),
            ports: Vec::new(),
            channels: Vec::new(),
            nominal_rate_hz: 1.0,
            actual_rate_hz: 0.0,
            received_samples: 0,
            lost_samples: 0,
            errors: 1,
            ranges: Vec::new(),
            warnings: vec!["late preflight".into()],
            fatal_error: Some("late".into()),
        }));

        let state = view.guided.as_ref().expect("guided");
        assert_eq!(state.active_run_id, Some(2));
        assert_eq!(state.page, GuidedPage::Experiment);
        assert!(state.preflight.is_none());
    }

    #[test]
    fn recording_setup_failure_after_preflight_returns_to_saving() {
        let mut view = guided_view();
        view.apply_app_event(AppEvent::PreflightStarted { run_id: 7 });
        view.apply_app_event(AppEvent::PreflightStopped { run_id: 7 });
        view.apply_app_event(AppEvent::OperationFailed {
            run_id: 8,
            message: "не удалось открыть запись".into(),
        });

        let state = view.guided.as_ref().expect("guided state");
        assert_eq!(state.page, GuidedPage::Saving);
        assert_eq!(state.active_run_id, Some(8));
        assert!(state.message.contains("не удалось открыть запись"));
    }

    #[test]
    fn guided_key_ignores_release_without_changing_state_or_modal_text() {
        let mut view = guided_view();
        {
            let state = view.guided.as_mut().expect("guided state");
            state.page = GuidedPage::Saving;
            state.name = "session".into();
            state.editing = Some(GuidedEdit::Name("session".into()));
        }
        let release = KeyEvent::new_with_kind(
            KeyCode::Char('n'),
            KeyModifiers::NONE,
            KeyEventKind::Release,
        );
        assert!(view.guided_key(release).is_none());
        let state = view.guided.as_ref().expect("guided state");
        assert_eq!(state.page, GuidedPage::Saving);
        assert!(matches!(
            state.editing,
            Some(GuidedEdit::Name(ref value)) if value == "session"
        ));
    }

    #[test]
    fn service_return_stack_is_explicit_for_home_and_dashboard() {
        let (tx, _) = std::sync::mpsc::sync_channel(1);
        let status = RuntimeStatus::default();
        let config = Config::default();

        let mut home = guided_view();
        home.guided_key(KeyEvent::new(KeyCode::Char('m'), KeyModifiers::NONE));
        assert_eq!(
            home.service.as_ref().expect("home menu").return_context,
            ReturnContext::Home
        );
        home.service_key(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &status,
            &tx,
            &config,
        );
        assert_eq!(
            home.service.as_ref().expect("settings").page,
            ServicePage::Settings
        );
        home.service_key(
            KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
            &status,
            &tx,
            &config,
        );
        assert_eq!(home.service.as_ref().expect("menu").page, ServicePage::Menu);
        home.service_key(
            KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
            &status,
            &tx,
            &config,
        );
        assert!(home.service.is_none());
        assert_eq!(home.guided.as_ref().expect("home").page, GuidedPage::Home);

        let mut dashboard = view();
        dashboard.open_service_menu(ReturnContext::Dashboard {
            mode: DashboardMode::Demo,
        });
        dashboard.service_key(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &status,
            &tx,
            &config,
        );
        dashboard.service_key(
            KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
            &status,
            &tx,
            &config,
        );
        assert_eq!(
            dashboard
                .service
                .as_ref()
                .expect("dashboard menu")
                .return_context,
            ReturnContext::Dashboard {
                mode: DashboardMode::Demo
            }
        );
        dashboard.service_key(
            KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
            &status,
            &tx,
            &config,
        );
        assert!(dashboard.service.is_none());
    }

    #[test]
    fn settings_discard_restores_snapshot_and_save_error_stays_visible() {
        let (tx, _) = std::sync::mpsc::sync_channel(1);
        let status = RuntimeStatus::default();
        let config = Config::default();
        let mut view = guided_view();
        view.open_service_menu(ReturnContext::Home);
        view.service_key(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &status,
            &tx,
            &config,
        );
        let original = view.settings.clone();
        view.settings.appearance.theme = settings::Theme::Light;
        view.dirty = true;
        view.service_key(
            KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
            &status,
            &tx,
            &config,
        );
        assert!(view.service.as_ref().expect("confirm").confirm_unsaved);
        view.service_key(
            KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE),
            &status,
            &tx,
            &config,
        );
        assert_eq!(view.settings, original);
        assert_eq!(view.service.as_ref().expect("menu").page, ServicePage::Menu);

        view.service.as_mut().expect("menu").page = ServicePage::Settings;
        view.settings.appearance.theme = settings::Theme::Light;
        view.settings_path = PathBuf::from("/definitely-missing-parent/lemon/settings.json");
        view.service_key(
            KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE),
            &status,
            &tx,
            &config,
        );
        assert_eq!(
            view.service.as_ref().expect("settings").page,
            ServicePage::Settings
        );
        assert!(!view.message.is_empty());
        assert_eq!(view.settings.appearance.theme, settings::Theme::Light);
    }

    #[test]
    fn general_menu_is_blocked_during_guided_experiment_and_release_is_ignored() {
        let mut view = guided_view();
        view.guided.as_mut().expect("guided").page = GuidedPage::Experiment;
        view.guided_key(KeyEvent::new(KeyCode::Char('m'), KeyModifiers::NONE));
        assert!(view.service.is_none());
        assert!(view
            .guided
            .as_ref()
            .expect("guided")
            .message
            .contains("недоступно"));

        view.guided.as_mut().expect("guided").page = GuidedPage::Home;
        view.guided_key(KeyEvent::new_with_kind(
            KeyCode::Char('m'),
            KeyModifiers::NONE,
            KeyEventKind::Release,
        ));
        assert!(view.service.is_none());
    }

    #[test]
    fn general_menu_is_blocked_during_dashboard_recording() {
        let mut view = view();
        let status = RuntimeStatus {
            recording_active: true,
            ..RuntimeStatus::default()
        };

        view.open_dashboard_service_menu(&status);

        assert!(view.service.is_none());
        assert!(view.message.contains("недоступно"));
    }

    #[test]
    fn general_menu_shortcut_explains_unavailable_guided_surfaces() {
        let mut view = guided_view();
        for page in [
            GuidedPage::Program,
            GuidedPage::Saving,
            GuidedPage::FolderPicker,
            GuidedPage::Preflight,
            GuidedPage::BetweenExperiments,
        ] {
            view.guided.as_mut().expect("guided state").page = page;
            view.guided_key(KeyEvent::new(KeyCode::Char('m'), KeyModifiers::NONE));
            assert!(view.service.is_none());
            assert!(view
                .guided
                .as_ref()
                .expect("guided state")
                .message
                .contains("Общее меню"));
        }
    }

    fn test_protocol_entry() -> experiment::Entry {
        let path =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../experiments/right-hand.json");
        let (protocol, hash) = experiment::Protocol::load(&path).expect("test protocol");
        let plan = protocol.resolve().expect("resolved plan");
        let seconds = protocol.preparation_seconds
            + plan
                .iter()
                .map(|trial| {
                    trial.baseline_seconds
                        + trial.cue_seconds
                        + trial.task_seconds
                        + trial.rest_seconds
                })
                .sum::<f64>();
        experiment::Entry::new(path, protocol, hash, plan.len(), seconds)
    }

    #[test]
    fn program_keyboard_contract_uses_enter_and_compact_fallbacks() {
        let mut view = guided_view();
        {
            let state = view.guided.as_mut().expect("guided state");
            state.page = GuidedPage::Program;
            state.entries = vec![test_protocol_entry()];
        }
        view.guided_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        view.guided_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(view.guided.as_ref().expect("guided state").queue.len(), 2);

        view.guided_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        assert_eq!(
            view.guided.as_ref().expect("guided state").focus,
            GuidedFocus::Session
        );
        view.guided_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT));
        assert_eq!(
            view.guided.as_ref().expect("guided state").focus,
            GuidedFocus::Library
        );
        view.guided_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        view.guided_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        view.guided_key(KeyEvent::new(KeyCode::Up, KeyModifiers::CONTROL));
        assert_eq!(
            view.guided
                .as_ref()
                .expect("guided state")
                .session_selection,
            0
        );
        view.guided_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE));
        assert_eq!(view.guided.as_ref().expect("guided state").queue.len(), 1);
        view.guided_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(
            view.guided.as_ref().expect("guided state").page,
            GuidedPage::Saving
        );
    }

    #[test]
    fn diagnostics_roundtrip_preserves_active_experiment_snapshot() {
        let mut view = guided_view();
        let snapshot = experiment_snapshot(experiment::Status::Task);
        view.apply_app_event(AppEvent::ExperimentStarted {
            run_id: 4,
            snapshot: snapshot.clone(),
        });

        view.guided_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE));
        assert_eq!(
            view.guided.as_ref().expect("guided state").page,
            GuidedPage::Diagnostics
        );
        view.guided_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));

        let state = view.guided.as_ref().expect("guided state");
        assert_eq!(state.page, GuidedPage::Experiment);
        assert_eq!(state.active_run_id, Some(4));
        assert_eq!(
            state
                .experiment
                .as_ref()
                .expect("experiment snapshot")
                .phase_remaining_ns,
            snapshot.phase_remaining_ns
        );
    }

    #[test]
    fn preflight_warning_starts_explicitly_but_critical_does_not() {
        let mut view = guided_view();
        let state = view.guided.as_mut().expect("guided state");
        state.page = GuidedPage::Preflight;
        state.preflight = Some(PreflightSnapshot {
            run_id: 1,
            readiness: PreflightReadiness::Critical,
            source: "serial".into(),
            ports: vec!["test".into()],
            channels: vec!["A0".into()],
            nominal_rate_hz: 250.0,
            actual_rate_hz: 0.0,
            received_samples: 0,
            lost_samples: 0,
            errors: 1,
            ranges: Vec::new(),
            warnings: Vec::new(),
            fatal_error: Some("port".into()),
        });
        assert!(view
            .guided_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .is_none());
        view.guided
            .as_mut()
            .expect("guided state")
            .preflight
            .as_mut()
            .expect("preflight snapshot")
            .readiness = PreflightReadiness::Warning;
        assert!(matches!(
            view.guided_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            Some(UiAction::StartRecording)
        ));
    }

    #[test]
    fn terminal_plans_distinguish_inline_alternate_and_cleanup() {
        assert_eq!(
            TerminalPresentation::Inline.plan(),
            TerminalPlan {
                raw_mode: true,
                hide_cursor: true,
                alternate_screen: false,
                restore_on_drop: true,
            }
        );
        assert_eq!(
            TerminalPresentation::Alternate.plan(),
            TerminalPlan {
                raw_mode: true,
                hide_cursor: true,
                alternate_screen: true,
                restore_on_drop: true,
            }
        );
    }

    #[test]
    fn panic_hook_guard_restores_previous_hook() {
        let _serial = PANIC_HOOK_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let original = std::panic::take_hook();
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let hook_calls = Arc::clone(&calls);
        std::panic::set_hook(Box::new(move |_| {
            hook_calls.fetch_add(1, Ordering::Relaxed);
        }));

        let plan = TerminalPlan {
            raw_mode: false,
            hide_cursor: false,
            alternate_screen: false,
            restore_on_drop: false,
        };
        let guard = PanicHookGuard::install(plan);
        let installed_state = Arc::downgrade(&guard.previous);
        drop(guard);
        let installed_hook_was_removed = installed_state.upgrade().is_none();
        let panic_was_caught = std::panic::catch_unwind(|| panic!("hook probe")).is_err();

        let restored_hook = std::panic::take_hook();
        std::panic::set_hook(original);
        drop(restored_hook);

        assert!(installed_hook_was_removed);
        assert!(panic_was_caught);
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }

    fn view() -> View {
        View::new(
            &Config::default(),
            UiOptions {
                settings: Settings::default(),
                settings_path: PathBuf::from("unused"),
                interrupt: Arc::new(AtomicBool::new(false)),
                data_directory_locked: false,
                experiment_directory: Config::default().recording_dir,
                experiment_session_name: Config::default().session.name,
                plugin_registry_path: PathBuf::from("unused-plugins.json"),
                experiment: None,
                presentation: TerminalPresentation::Alternate,
                guided: None,
                sample_rate_source: "значение по умолчанию".into(),
                sample_rate_base_hz: 250.0,
                return_to_home: false,
                replay_panel: None,
            },
        )
    }
    fn spectral_block(
        sequence: u64,
        ready: [bool; 2],
        warming: [bool; 2],
    ) -> Arc<ProcessedSignalBlock> {
        let timestamp_ns = sequence * 4_000_000;
        let ids = ["A0", "A2"];
        let spectra = ids
            .iter()
            .enumerate()
            .filter(|(i, _)| ready[*i])
            .map(|(_, id)| ChannelSpectrum {
                channel: (*id).into(),
                timestamp_ns,
                raw_psd: vec![0.0, 1.0],
                filtered_psd: vec![0.0, 0.5],
                mains_ratio: 0.0,
                segment_id: 0,
                sample_count: 500,
                frequency_resolution_hz: 10.0,
                window_function: WindowFunction::HannSymmetric,
            })
            .collect::<Vec<_>>();
        Arc::new(ProcessedSignalBlock {
            sequence,
            started_at: timestamp_ns,
            sample_rate_hz: 250.0,
            raw_channels: ids
                .iter()
                .map(|id| ChannelSamples {
                    id: (*id).into(),
                    device: "fixture".into(),
                    samples: vec![Sample {
                        sequence,
                        timestamp_ns,
                        value: 1.0,
                        flags: vec![],
                    }],
                })
                .collect(),
            filtered_channels: ids
                .iter()
                .map(|id| FilteredChannel {
                    id: (*id).into(),
                    samples: vec![Some(1.0)],
                })
                .collect(),
            sample_metadata: warming
                .iter()
                .map(|warm| {
                    vec![ProcessedSampleMetadata {
                        segment_id: 0,
                        sample_valid: !warm,
                        filter_warmup: *warm,
                        artifact_rejected: false,
                        flags: if *warm {
                            vec![SignalFlag::FilterWarmup]
                        } else {
                            vec![]
                        },
                    }]
                })
                .collect(),
            channel_quality: vec![SignalQuality::Unknown; 2],
            spectrum: (!spectra.is_empty()).then_some(SpectrumSnapshot {
                timestamp_ns,
                frequencies: vec![0.0, 10.0],
                channels: spectra,
            }),
            band_power: Some(
                ids.iter()
                    .enumerate()
                    .filter(|(i, _)| ready[*i])
                    .map(|(_, id)| BandPower {
                        channel: (*id).into(),
                        band: "Theta".into(),
                        absolute: 1.0,
                        relative: 0.5,
                        smoothed: 1.0,
                        baseline_change_pct: None,
                        asymmetry: None,
                        segment_id: 0,
                        quality_status: SignalQuality::Good,
                    })
                    .collect(),
            ),
            flags: if ready.iter().all(|ready| !ready) {
                vec![SignalFlag::InsufficientData]
            } else {
                vec![]
            },
            lost_samples: 0,
            invalid_samples: 0,
            outliers: 0,
            skew_ms: None,
        })
    }

    #[test]
    fn spectrum_panels_keep_positions_through_warmup_partial_frames_and_recovery() {
        use ratatui::backend::TestBackend;
        let config = Config::default();
        for (width, height) in [(120, 36), (60, 20)] {
            let mut v = view();
            v.page = 2;
            let render = |v: &View| {
                let mut terminal =
                    Terminal::new(TestBackend::new(width, height)).expect("terminal");
                terminal
                    .draw(|frame| {
                        render::draw(frame, &config, &[], v, &RuntimeStatus::default(), 0)
                    })
                    .expect("draw");
                terminal
                    .backend()
                    .buffer()
                    .content
                    .chunks(width as usize)
                    .map(|row| row.iter().map(|cell| cell.symbol()).collect::<String>())
                    .collect::<Vec<_>>()
            };
            v.accept(spectral_block(0, [true, true], [false, false]));
            let before = render(&v);
            let positions = ["A0 |", "A2 |"].map(|title| {
                before
                    .iter()
                    .position(|line| line.contains(title))
                    .expect("panel")
            });
            v.accept(spectral_block(1, [false, true], [true, false]));
            let waiting = render(&v);
            assert!(waiting[positions[0]].contains("A0 | Filter warmup"));
            assert!(waiting[positions[1]].contains("A2 | peak"));
            assert!(!v.bands.iter().any(|band| band.channel == "A0"));
            // Ordinary blocks between FFT hops must not erase the ready channel.
            v.accept(spectral_block(2, [false, false], [true, false]));
            assert!(render(&v)[positions[1]].contains("A2 | peak"));
            v.accept(spectral_block(3, [true, false], [false, false]));
            let recovered = render(&v);
            for (index, id) in ["A0", "A2"].iter().enumerate() {
                assert!(recovered[positions[index]].contains(&format!("{id} | peak")));
            }
            // Cached FFT arrival order must not change channel selection.
            v.settings.waveform.channels = 2;
            let selected = render(&v).join("\n");
            assert!(selected.contains("A2 | peak"));
            assert!(!selected.contains("A0 | peak"));
            v.settings.waveform.channels = 0;
            v.accept(spectral_block(4, [false, false], [true, true]));
            let reset = render(&v);
            assert!(reset[positions[0]].contains("A0 | Filter warmup"));
            assert!(reset[positions[1]].contains("A2 | Filter warmup"));
            assert!(v.bands.is_empty());
        }
    }

    #[test]
    fn storage_reset_restores_experiment_defaults_and_respects_cli_directory() {
        let mut v = view();
        v.settings.storage.directory = Some("user-dir".into());
        v.settings.storage.session_name = Some("user-session".into());
        v.apply_settings(&Settings::default());
        assert_eq!(v.directory, "user-dir");
        let before = v.settings.clone();
        v.settings.reset_group(1);
        v.apply_settings(&before);
        assert_eq!(v.directory, v.experiment_directory);
        assert_eq!(v.session.name, v.experiment_session_name);
        v.directory_locked = true;
        v.directory = "cli-dir".into();
        v.settings.storage.directory = Some("different".into());
        v.apply_settings(&Settings::default());
        assert_eq!(v.directory, "cli-dir");
    }
    #[test]
    fn waveform_style_defaults_cycles_and_roundtrips_without_experiment_changes() {
        let mut v = view();
        assert_eq!(v.settings.waveform.style, settings::WaveStyle::Line);
        v.page = 1;
        let (tx, _) = std::sync::mpsc::sync_channel(1);
        for expected in [
            settings::WaveStyle::Points,
            settings::WaveStyle::Envelope,
            settings::WaveStyle::Line,
        ] {
            v.key(
                KeyEvent::from(KeyCode::Char('g')),
                &RuntimeStatus::default(),
                &tx,
                &Config::default(),
            );
            assert_eq!(v.settings.waveform.style, expected);
            let stored = serde_json::to_string(&v.settings).expect("settings");
            assert_eq!(
                serde_json::from_str::<Settings>(&stored)
                    .expect("reload")
                    .waveform
                    .style,
                expected
            );
        }
        let old: Settings = serde_json::from_str(r#"{"waveform":{"mode":"Both","seconds":5.0}}"#)
            .expect("old preferences");
        assert_eq!(old.waveform.style, settings::WaveStyle::Line);
    }
    #[test]
    fn active_recording_always_confirms_quit() {
        let mut v = view();
        let mut status = RuntimeStatus {
            recording_active: true,
            ..RuntimeStatus::default()
        };
        assert!(!v.request_quit(&status));
        assert!(matches!(v.overlay, Some(Overlay::Quit)));
        let (tx, _) = std::sync::mpsc::sync_channel(1);
        assert!(!v.key(
            KeyEvent::from(KeyCode::Char('n')),
            &status,
            &tx,
            &Config::default()
        ));
        assert!(v.overlay.is_none());
        status.recording_active = false;
        assert!(v.request_quit(&status));
    }
    #[test]
    fn escape_closes_help_without_quitting() {
        let mut v = view();
        v.overlay = Some(Overlay::Help);
        let (tx, _) = std::sync::mpsc::sync_channel(1);
        assert!(!v.key(
            KeyEvent::from(KeyCode::Esc),
            &RuntimeStatus::default(),
            &tx,
            &Config::default()
        ));
        assert!(v.overlay.is_none());
    }
    #[test]
    fn advanced_does_not_change_dsp() {
        let mut s = Settings::default();
        let before = s.clone();
        for f in FIELDS.iter().filter(|f| f.group() == 5) {
            f.adjust(&mut s, 1);
        }
        assert_eq!(s, before);
    }
    #[test]
    fn plugins_screen_keeps_unavailable_entries_nonfatal() {
        let root = std::env::temp_dir().join(format!("lemon-tui-plugins-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("temp");
        let registry = root.join("plugins.json");
        std::fs::write(&registry,format!(r#"{{"schema_version":1,"plugins":[{{"id":"missing","path":"{}","enabled":true}}]}}"#,root.join("missing").display())).expect("registry");
        let v = View::new(
            &Config::default(),
            UiOptions {
                settings: Settings::default(),
                settings_path: root.join("settings.json"),
                interrupt: Arc::new(AtomicBool::new(false)),
                data_directory_locked: false,
                experiment_directory: "recordings".into(),
                experiment_session_name: "session".into(),
                plugin_registry_path: registry,
                experiment: None,
                presentation: TerminalPresentation::Alternate,
                guided: None,
                sample_rate_source: "значение по умолчанию".into(),
                sample_rate_base_hz: 250.0,
                return_to_home: false,
                replay_panel: None,
            },
        );
        assert_eq!(v.plugins.len(), 1);
        assert_eq!(v.plugins[0].state, plugins::PluginState::Unavailable);
        assert!(v.message.contains("Недоступны подключённые плагины"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn plugins_refresh_preserves_selection_and_never_runs_entrypoints() {
        use std::os::unix::fs::PermissionsExt;

        let root = std::env::temp_dir().join(format!(
            "lemon-tui-plugin-preview-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        let marker = root.join("entrypoint-ran");
        let first = root.join("first");
        let second = root.join("second");
        for (directory, id) in [(&first, "first"), (&second, "second")] {
            std::fs::create_dir_all(directory).expect("plugin directory");
            let entrypoint = directory.join("entrypoint.sh");
            std::fs::write(
                &entrypoint,
                format!("#!/bin/sh\ntouch '{}'\n", marker.display()),
            )
            .expect("entrypoint");
            std::fs::set_permissions(&entrypoint, std::fs::Permissions::from_mode(0o755))
                .expect("entrypoint permissions");
            std::fs::write(
                directory.join("plugin.json"),
                format!(
                    r#"{{"schema_version":1,"id":"{id}","display_name":"{id}","version":"1.0.0","api_version":1,"description":"test plugin","entrypoint":{{"program":"entrypoint.sh"}}}}"#
                ),
            )
            .expect("manifest");
        }
        let registry = root.join("plugins.json");
        std::fs::write(
            &registry,
            format!(
                r#"{{"schema_version":1,"plugins":[{{"id":"first","path":"{}","enabled":true}},{{"id":"second","path":"{}","enabled":true}}]}}"#,
                first.display(),
                second.display()
            ),
        )
        .expect("registry");
        let mut view = View::new(
            &Config::default(),
            UiOptions {
                settings: Settings::default(),
                settings_path: root.join("settings.json"),
                interrupt: Arc::new(AtomicBool::new(false)),
                data_directory_locked: false,
                experiment_directory: "recordings".into(),
                experiment_session_name: "session".into(),
                plugin_registry_path: registry,
                experiment: None,
                presentation: TerminalPresentation::Inline,
                guided: None,
                sample_rate_source: "значение по умолчанию".into(),
                sample_rate_base_hz: 250.0,
                return_to_home: false,
                replay_panel: None,
            },
        );
        view.plugin_selection = 1;
        view.refresh_plugins();
        assert_eq!(view.plugins[view.plugin_selection].id, "second");

        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        view.open_service_menu(ReturnContext::Home);
        view.service.as_mut().expect("menu").page = ServicePage::Plugins;
        view.service_key(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &RuntimeStatus::default(),
            &tx,
            &Config::default(),
        );
        assert!(matches!(view.overlay, Some(Overlay::PluginDetails)));
        view.key(
            KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
            &RuntimeStatus::default(),
            &tx,
            &Config::default(),
        );
        view.service_key(
            KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE),
            &RuntimeStatus::default(),
            &tx,
            &Config::default(),
        );
        assert!(
            !marker.exists(),
            "plugin entrypoint must not run while browsing"
        );
        assert!(
            view.latest.is_none(),
            "Plugins must not create a signal Runtime"
        );
        assert!(
            rx.try_recv().is_err(),
            "Plugins must not send Runtime commands"
        );

        view.service_key(
            KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE),
            &RuntimeStatus::default(),
            &tx,
            &Config::default(),
        );
        for character in "second".chars() {
            view.key(
                KeyEvent::new(KeyCode::Char(character), KeyModifiers::NONE),
                &RuntimeStatus::default(),
                &tx,
                &Config::default(),
            );
        }
        view.key(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &RuntimeStatus::default(),
            &tx,
            &Config::default(),
        );
        assert_eq!(view.plugin_filter, "second");
        assert_eq!(view.plugins[view.plugin_selection].id, "second");
        view.save_edit(
            EditTarget::PluginFilter,
            String::new(),
            &RuntimeStatus::default(),
            &tx,
        )
        .expect("clear filter");

        view.remove_plugin();
        assert_eq!(view.plugins.len(), 1);
        assert_eq!(view.plugins[view.plugin_selection].id, "first");
        let before = view
            .plugins
            .iter()
            .map(|plugin| plugin.id.clone())
            .collect::<Vec<_>>();
        let error = view.save_edit(
            EditTarget::PluginPath,
            root.join("missing").display().to_string(),
            &RuntimeStatus::default(),
            &tx,
        );
        assert!(error.is_err());
        assert_eq!(
            view.plugins
                .iter()
                .map(|plugin| plugin.id.clone())
                .collect::<Vec<_>>(),
            before
        );
        let malformed = root.join("malformed");
        std::fs::create_dir_all(&malformed).expect("malformed directory");
        std::fs::write(malformed.join("plugin.json"), "{").expect("malformed manifest");
        let error = view.save_edit(
            EditTarget::PluginPath,
            malformed.display().to_string(),
            &RuntimeStatus::default(),
            &tx,
        );
        assert!(error.is_err());
        assert_eq!(
            view.plugins
                .iter()
                .map(|plugin| plugin.id.clone())
                .collect::<Vec<_>>(),
            before
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn plugins_return_to_general_menu_before_home_or_dashboard() {
        let (tx, _) = std::sync::mpsc::sync_channel(1);
        let status = RuntimeStatus::default();
        let config = Config::default();
        for context in [
            ReturnContext::Home,
            ReturnContext::Dashboard {
                mode: DashboardMode::Demo,
            },
        ] {
            let mut view = view();
            view.open_service_menu(context);
            view.service.as_mut().expect("menu").selection = 1;
            view.service_key(
                KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
                &status,
                &tx,
                &config,
            );
            assert_eq!(
                view.service.as_ref().expect("plugins").page,
                ServicePage::Plugins
            );
            view.service_key(
                KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
                &status,
                &tx,
                &config,
            );
            assert_eq!(view.service.as_ref().expect("menu").page, ServicePage::Menu);
            view.service_key(
                KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
                &status,
                &tx,
                &config,
            );
            assert!(view.service.is_none());
        }
    }
    #[test]
    fn settings_categories_keep_fields_accessible_and_lock_acquisition() {
        let mut v = view();
        v.page = 5;
        let (tx, _) = std::sync::mpsc::sync_channel(1);
        let config = Config::default();
        let status = RuntimeStatus {
            recording_active: true,
            ..RuntimeStatus::default()
        };
        for category in 0..5 {
            assert_eq!(FIELDS[v.selection].category(), category);
            let count = FIELDS.iter().filter(|f| f.category() == category).count();
            let mut visited = Vec::new();
            for _ in 0..count {
                visited.push(v.selection);
                v.key(KeyEvent::from(KeyCode::Down), &status, &tx, &config);
            }
            visited.sort();
            visited.dedup();
            assert_eq!(visited.len(), count);
            v.key(KeyEvent::from(KeyCode::Char(']')), &status, &tx, &config);
        }
        let before = v.settings.clone();
        v.selection = FIELDS
            .iter()
            .position(|f| *f == Field::Quality)
            .expect("quality");
        v.key(KeyEvent::from(KeyCode::Right), &status, &tx, &config);
        v.key(KeyEvent::from(KeyCode::Enter), &status, &tx, &config);
        assert!(matches!(v.overlay, Some(Overlay::Details(Field::Quality))));
        v.key(KeyEvent::from(KeyCode::Esc), &status, &tx, &config);
        assert!(v.overlay.is_none());
        assert_eq!(v.settings, before);
    }
}
