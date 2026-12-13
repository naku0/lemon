//! Interactive session coordinator; each item uses the ordinary runtime/engine.
use crate::experiment_controller;
use app::Runtime;
use core_types::{Broadcast, Command, Config, RecordingRequest, Result, RuntimeStatus};
use experiment::{self, ExecutionOutcome, ItemStatus, Session};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::{atomic::AtomicBool, mpsc, Arc},
    time::{Duration, Instant},
};
use tui::{
    settings::Settings, ActiveConfigurationOwned, AppEvent, DashboardRequest, DashboardResume,
    GuidedBridge, PreflightReadiness, PreflightSnapshot, Selection, SessionItemSnapshot,
    TerminalPresentation, UiAction, UiOptions,
};

struct LocalFolderAccess;

impl tui::FolderAccess for LocalFolderAccess {
    fn directories(&self, root: &Path) -> Result<Vec<PathBuf>> {
        let mut directories = fs::read_dir(root)
            .map_err(|error| error.to_string())?
            .map(|entry| {
                entry.map(|entry| entry.path()).map_err(|error| {
                    format!(
                        "не удалось прочитать элемент каталога {}: {error}",
                        root.display()
                    )
                })
            })
            .collect::<Result<Vec<_>>>()?
            .into_iter()
            .filter(|path| path.is_dir())
            .collect::<Vec<_>>();
        directories.sort();
        Ok(directories)
    }

    fn create_directory(&self, root: &Path, name: &str) -> Result<PathBuf> {
        experiment::validate_name(name)?;
        let path = root.join(name);
        fs::create_dir(&path).map_err(|error| error.to_string())?;
        Ok(path)
    }

    fn validate_directory(&self, path: &Path) -> Result<()> {
        fs::read_dir(path)
            .map(|_| ())
            .map_err(|error| format!("не удалось прочитать каталог {}: {error}", path.display()))
    }
}

fn protocols(directory: Option<PathBuf>, settings_path: &Path) -> Result<PathBuf> {
    if let Some(path) =
        directory.or_else(|| std::env::var_os("LEMON_PROTOCOLS_DIR").map(PathBuf::from))
    {
        return Ok(path);
    }
    let directory = settings_path
        .parent()
        .ok_or("Нет каталога настроек")?
        .join("protocols");
    fs::create_dir_all(&directory).map_err(|e| e.to_string())?;
    for (name, content) in [
        (
            "right-hand.json",
            include_str!("../../../experiments/right-hand.json"),
        ),
        (
            "left-hand.json",
            include_str!("../../../experiments/left-hand.json"),
        ),
        (
            "right-wrist.json",
            include_str!("../../../experiments/right-wrist.json"),
        ),
        (
            "left-wrist.json",
            include_str!("../../../experiments/left-wrist.json"),
        ),
        ("face.json", include_str!("../../../experiments/face.json")),
        (
            "mixed-hands.json",
            include_str!("../../../experiments/mixed-hands.json"),
        ),
    ] {
        use std::io::Write;
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(directory.join(name))
        {
            Ok(mut file) => file
                .write_all(content.as_bytes())
                .map_err(|e| e.to_string())?,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(directory)
}

fn readiness(count: u64, elapsed: f64, critical: bool, has_warnings: bool) -> PreflightReadiness {
    if critical {
        PreflightReadiness::Critical
    } else if count == 0 || elapsed < 3.0 {
        PreflightReadiness::Waiting
    } else if has_warnings {
        PreflightReadiness::Warning
    } else {
        PreflightReadiness::Ready
    }
}

pub fn run(
    config: Config,
    mut settings: Settings,
    settings_path: PathBuf,
    directory: Option<PathBuf>,
    config_file: String,
    sample_rate_source: String,
    sample_rate_base_hz: f64,
) -> Result<()> {
    let directory = protocols(directory, &settings_path)?;
    let channel_names = if config.source.serial_channel_tags.is_empty() {
        (0..config.source.channels)
            .map(|index| format!("ch{index}"))
            .collect::<Vec<_>>()
    } else {
        config.source.serial_channel_tags.clone()
    };
    let registry = plugins::default_registry_path().map_err(|e| e.to_string())?;
    let mut dashboard_resume = None;
    loop {
        let mut broadcast = Broadcast::default();
        let subscription = broadcast.subscribe(1);
        let (commands, _) = std::sync::mpsc::sync_channel(1);
        let stop = Arc::new(AtomicBool::new(false));
        let (action_tx, action_rx) = mpsc::sync_channel(32);
        let (event_tx, event_rx) = mpsc::sync_channel(256);
        let coordinator_config = config.clone();
        let coordinator =
            std::thread::spawn(move || coordinator_loop(coordinator_config, action_rx, event_tx));
        let ui_result = tui::run(
            &config,
            &[],
            subscription,
            commands,
            Arc::new(std::sync::Mutex::new(RuntimeStatus::default())),
            stop,
            UiOptions {
                settings,
                settings_path: settings_path.clone(),
                interrupt: Arc::new(AtomicBool::new(false)),
                data_directory_locked: false,
                experiment_directory: directory.display().to_string(),
                experiment_session_name: config.session.name.clone(),
                plugin_registry_path: registry.clone(),
                experiment: None,
                presentation: TerminalPresentation::Inline,
                guided: Some(tui::GuidedOptions {
                    protocols_directory: directory.clone(),
                    output_root: PathBuf::from(&config.recording_dir),
                    demo: config.source.mode == "synthetic",
                    configuration: ActiveConfigurationOwned {
                        file: config_file.clone(),
                        source: config.source.mode.clone(),
                        ports: config.source.ports.clone(),
                        channels: channel_names.clone(),
                        sample_rate_hz: config.source.sample_rate_hz,
                        sample_rate_source: sample_rate_source.clone(),
                        sample_rate_base_hz,
                    },
                    folder_access: Arc::new(LocalFolderAccess),
                    bridge: GuidedBridge {
                        actions: action_tx,
                        events: Arc::new(std::sync::Mutex::new(event_rx)),
                    },
                    dashboard_resume: dashboard_resume.take(),
                }),
                sample_rate_source: sample_rate_source.clone(),
                sample_rate_base_hz,
                return_to_home: false,
                replay_panel: None,
            },
        );
        let coordinator_result = coordinator
            .join()
            .map_err(|_| "guided coordinator panicked".to_string())?;
        coordinator_result?;
        let exit = ui_result?;
        settings = exit.settings;
        match exit.action {
            UiAction::LaunchDashboard(request) => {
                match run_dashboard(
                    &config,
                    request.clone(),
                    &mut settings,
                    settings_path.clone(),
                    registry.clone(),
                    sample_rate_source.clone(),
                    sample_rate_base_hz,
                ) {
                    Ok(true) => {}
                    Ok(false) => return Ok(()),
                    Err(message) => {
                        dashboard_resume = Some(DashboardResume { request, message });
                    }
                }
            }
            UiAction::Exit => return Ok(()),
            _ => return Ok(()),
        }
    }
}

fn run_dashboard(
    base: &Config,
    request: DashboardRequest,
    settings: &mut Settings,
    settings_path: PathBuf,
    registry: PathBuf,
    sample_rate_source: String,
    sample_rate_base_hz: f64,
) -> Result<bool> {
    let mut prepared = None;
    let mut dashboard_sample_rate_source = sample_rate_source;
    let mut dashboard_sample_rate_base_hz = sample_rate_base_hz;
    let mut config = match &request {
        DashboardRequest::Replay(input) => {
            let normalized =
                storage::external::prepare(input, &storage::external::Options::default(), base)?;
            let metadata = storage::read_metadata(&normalized.path)?;
            let mut replay = metadata.config;
            replay.source.units = metadata.units;
            replay.source.mode = "replay".into();
            replay.source.replay_path = normalized.path.to_string_lossy().into_owned();
            replay.source.replay_speed = base.source.replay_speed;
            dashboard_sample_rate_source = "метаданные воспроизводимой записи".into();
            dashboard_sample_rate_base_hz = replay.source.sample_rate_hz;
            prepared = Some(normalized);
            replay
        }
        DashboardRequest::Demo => {
            let mut demo = base.clone();
            demo.source.mode = "synthetic".into();
            demo.source.ports.clear();
            demo.source.replay_path.clear();
            demo
        }
        DashboardRequest::Live => {
            if !matches!(base.source.mode.as_str(), "serial" | "serial-test") {
                return Err(format!(
                    "Текущая конфигурация использует источник '{}'. Для live выберите serial-конфигурацию и повторите подключение.",
                    base.source.mode
                ));
            }
            base.clone()
        }
    };
    config.session = base.session.clone();
    let source = source::open(&config.source)?;
    let (mut runtime, mut cartridge) =
        crate::replay_cartridge::start_runtime(&config, source, false, true, registry.clone())?;
    let subscription = match runtime.subscription.take() {
        Some(subscription) => subscription,
        None => {
            let shutdown = runtime.shutdown();
            return match shutdown {
                Ok(_) => Err("dashboard: TUI subscription missing".into()),
                Err(error) => Err(format!(
                    "dashboard: TUI subscription missing; Runtime shutdown failed: {error}"
                )),
            };
        }
    };
    let ports = source::list_ports().unwrap_or_default();
    let ui_result = tui::run(
        &config,
        &ports,
        subscription,
        runtime.commands.clone(),
        runtime.status.clone(),
        runtime.stop.clone(),
        UiOptions {
            settings: settings.clone(),
            settings_path,
            interrupt: Arc::new(AtomicBool::new(false)),
            data_directory_locked: false,
            experiment_directory: config.recording_dir.clone(),
            experiment_session_name: config.session.name.clone(),
            plugin_registry_path: registry,
            experiment: None,
            presentation: TerminalPresentation::Alternate,
            guided: None,
            sample_rate_source: dashboard_sample_rate_source,
            sample_rate_base_hz: dashboard_sample_rate_base_hz,
            return_to_home: true,
            replay_panel: cartridge.as_mut().and_then(|cartridge| cartridge.ui.take()),
        },
    );
    drop(cartridge);
    let shutdown = runtime.shutdown();
    drop(prepared);
    let exit = ui_result?;
    *settings = exit.settings;
    shutdown?;
    Ok(matches!(exit.action, UiAction::ReturnHome))
}

struct PreflightRun {
    run_id: u64,
    runtime: Runtime,
    started: Instant,
    first_sample: Option<Instant>,
    count: u64,
    ranges: BTreeMap<String, (f64, f64)>,
    selection: Selection,
}

struct RecordingRun {
    run_id: u64,
    index: usize,
    runtime: Runtime,
    controller: experiment_controller::Handle,
    worker: std::thread::JoinHandle<Result<PathBuf>>,
    ranges: BTreeMap<String, (f64, f64)>,
}

struct ReplayRun {
    run_id: u64,
    runtime: Runtime,
    _prepared: storage::external::Prepared,
}

struct SessionRun {
    selection: Selection,
    session: Session,
    directory: PathBuf,
    preflight_warnings: Vec<String>,
}

fn coordinator_loop(
    config: Config,
    actions: mpsc::Receiver<UiAction>,
    events: mpsc::SyncSender<AppEvent>,
) -> Result<()> {
    let mut generation = 0u64;
    let mut preflight: Option<PreflightRun> = None;
    let mut recording: Option<RecordingRun> = None;
    let mut replay: Option<ReplayRun> = None;
    let mut session: Option<SessionRun> = None;
    loop {
        match actions.recv_timeout(Duration::from_millis(10)) {
            Ok(action) => match action {
                UiAction::StartGuidedSession { selection } => {
                    generation = generation.saturating_add(1);
                    match source::open(&config.source)
                        .and_then(|source| Runtime::start(config.clone(), source, false))
                    {
                        Ok(runtime) => {
                            preflight = Some(PreflightRun {
                                run_id: generation,
                                runtime,
                                started: Instant::now(),
                                first_sample: None,
                                count: 0,
                                ranges: BTreeMap::new(),
                                selection,
                            });
                            send_event(
                                &events,
                                AppEvent::PreflightStarted { run_id: generation },
                                true,
                            );
                        }
                        Err(message) => send_event(
                            &events,
                            AppEvent::OperationFailed {
                                run_id: generation,
                                message,
                            },
                            true,
                        ),
                    }
                }
                UiAction::ReturnToSaving => {
                    if let Some(run) = preflight.take() {
                        let run_id = run.run_id;
                        let _ = run.runtime.shutdown();
                        send_event(&events, AppEvent::PreflightStopped { run_id }, true);
                    }
                }
                UiAction::StartRecording => {
                    if let Some(run) = preflight.take() {
                        let preflight_run_id = run.run_id;
                        let run_id = preflight_run_id.saturating_add(1);
                        generation = generation.max(run_id);
                        let warnings = preflight_warnings(&run, &config);
                        let selection = run.selection;
                        if let Err(error) = run.runtime.shutdown() {
                            send_event(
                                &events,
                                AppEvent::PreflightStopped {
                                    run_id: preflight_run_id,
                                },
                                true,
                            );
                            send_event(
                                &events,
                                AppEvent::OperationFailed {
                                    run_id,
                                    message: error,
                                },
                                true,
                            );
                            continue;
                        }
                        send_event(
                            &events,
                            AppEvent::PreflightStopped {
                                run_id: preflight_run_id,
                            },
                            true,
                        );
                        match Session::create(
                            &selection.root,
                            &selection.name,
                            &selection.queue,
                            config.source.clone(),
                            config.session.clone(),
                        ) {
                            Ok((created, directory)) => {
                                let mut context = SessionRun {
                                    selection,
                                    session: created,
                                    directory,
                                    preflight_warnings: warnings,
                                };
                                match start_recording(&config, &context, 0, run_id) {
                                    Ok(run) => {
                                        announce_recording(&run, &events);
                                        recording = Some(run);
                                    }
                                    Err(error) => {
                                        fail_session_start(&mut context, 0, error)?;
                                        finish_session_event(&mut context, run_id, &events)?;
                                    }
                                }
                                session = Some(context);
                            }
                            Err(message) => send_event(
                                &events,
                                AppEvent::OperationFailed { run_id, message },
                                true,
                            ),
                        }
                    }
                }
                UiAction::PauseResumeExperiment => {
                    if let Some(run) = &recording {
                        let _ = run
                            .controller
                            .commands
                            .try_send(experiment::Control::PauseResume);
                    }
                }
                UiAction::CancelExperiment => {
                    if let Some(run) = &recording {
                        let _ = run
                            .controller
                            .commands
                            .try_send(experiment::Control::Cancel(
                                "Остановлено пользователем".into(),
                            ));
                    }
                }
                UiAction::ContinueQueue => {
                    if let Some(context) = &session {
                        let index = context
                            .session
                            .experiments()
                            .iter()
                            .position(|item| item.status() == ItemStatus::NotStarted);
                        if let Some(index) = index {
                            generation = generation.saturating_add(1);
                            match start_recording(&config, context, index, generation) {
                                Ok(run) => {
                                    announce_recording(&run, &events);
                                    recording = Some(run);
                                }
                                Err(error) => {
                                    let context = session
                                        .as_mut()
                                        .expect("session exists while continuing its queue");
                                    fail_session_start(context, index, error)?;
                                    finish_session_event(context, generation, &events)?;
                                }
                            }
                        } else if let Some(context) = &mut session {
                            finish_session_event(context, generation, &events)?;
                        }
                    }
                }
                UiAction::FinishSession => {
                    if let Some(context) = &mut session {
                        finish_session_event(context, generation, &events)?;
                    }
                }
                UiAction::AnalyzeInput { input, output } => {
                    run_analysis(&config, input, output, &events);
                }
                UiAction::AnalyzeSessionItem(index) => {
                    if let Some(context) = &session {
                        if let Some(input) = recording_path(context, index) {
                            let output = context.directory.join(format!(
                                "analysis-{}-{}",
                                index + 1,
                                experiment::now_ms()
                            ));
                            run_analysis(&config, input, output, &events);
                        }
                    }
                }
                UiAction::ReplayInput(input) => {
                    if let Some(run) = replay.take() {
                        let _ = run.runtime.shutdown();
                    }
                    generation = generation.saturating_add(1);
                    match start_replay(&config, input.clone(), generation) {
                        Ok(run) => {
                            send_event(
                                &events,
                                AppEvent::ReplayStarted {
                                    run_id: generation,
                                    path: input,
                                },
                                true,
                            );
                            replay = Some(run);
                        }
                        Err(message) => send_event(
                            &events,
                            AppEvent::OperationFailed {
                                run_id: generation,
                                message,
                            },
                            true,
                        ),
                    }
                }
                UiAction::ReplaySessionItem(index) => {
                    let input = session
                        .as_ref()
                        .and_then(|context| recording_path(context, index));
                    if let Some(input) = input {
                        if let Some(run) = replay.take() {
                            let _ = run.runtime.shutdown();
                        }
                        generation = generation.saturating_add(1);
                        match start_replay(&config, input.clone(), generation) {
                            Ok(run) => {
                                send_event(
                                    &events,
                                    AppEvent::ReplayStarted {
                                        run_id: generation,
                                        path: input,
                                    },
                                    true,
                                );
                                replay = Some(run);
                            }
                            Err(message) => send_event(
                                &events,
                                AppEvent::OperationFailed {
                                    run_id: generation,
                                    message,
                                },
                                true,
                            ),
                        }
                    }
                }
                UiAction::ReturnHome => {
                    if let Some(run) = replay.take() {
                        let _ = run.runtime.shutdown();
                    }
                    if let Some(run) = preflight.take() {
                        let _ = run.runtime.shutdown();
                    }
                    if let Some(run) = recording.take() {
                        let _ = run.controller.commands.send(experiment::Control::Cancel(
                            "Возврат на главный экран".into(),
                        ));
                        let _ = run.runtime.shutdown();
                        let _ = run.worker.join();
                    }
                    session = None;
                }
                UiAction::LaunchDashboard(_) => {
                    // LaunchDashboard closes the inline TUI and is handled by
                    // the outer presentation coordinator, never this worker.
                }
                UiAction::OpenPlugins | UiAction::OpenSettings => {}
                UiAction::Exit => break,
            },
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        if let Some(run) = &mut preflight {
            poll_preflight(run, &config, &events)?;
        }
        if let Some(run) = &mut recording {
            poll_recording(run, &events)?;
        }
        if let Some(run) = &mut replay {
            poll_replay(run, &events)?;
        }
        if replay.as_ref().is_some_and(|run| {
            run.runtime
                .status
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .finished
        }) {
            let run = replay
                .take()
                .expect("finished replay was checked immediately before take");
            let run_id = run.run_id;
            let result = run.runtime.shutdown();
            let message = result.map_or_else(
                |error| format!("Воспроизведение завершилось с ошибкой: {error}"),
                |_| "Воспроизведение завершено".into(),
            );
            send_event(&events, AppEvent::ReplayFinished { run_id, message }, true);
        }
        if recording
            .as_ref()
            .is_some_and(|run| run.worker.is_finished())
        {
            let run = recording
                .take()
                .expect("finished recording was checked immediately before take");
            if let Some(context) = &mut session {
                let failed = finish_recording(run, context, &events)?;
                let queue_finished = !context
                    .session
                    .experiments()
                    .iter()
                    .any(|item| item.status() == ItemStatus::NotStarted);
                if failed || queue_finished {
                    finish_session_event(context, generation, &events)?;
                }
            }
        }
    }
    if let Some(run) = preflight {
        let _ = run.runtime.shutdown();
    }
    if let Some(run) = recording {
        let _ = run.controller.commands.send(experiment::Control::Cancel(
            "LEMON закрыт пользователем".into(),
        ));
        let _ = run.runtime.shutdown();
        let _ = run.worker.join();
    }
    if let Some(run) = replay {
        let _ = run.runtime.shutdown();
    }
    Ok(())
}

fn send_event(events: &mpsc::SyncSender<AppEvent>, event: AppEvent, essential: bool) {
    if essential {
        let _ = events.send(event);
    } else {
        let _ = events.try_send(event);
    }
}

fn announce_recording(run: &RecordingRun, events: &mpsc::SyncSender<AppEvent>) {
    let snapshot = run
        .controller
        .snapshot
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .clone();
    send_event(
        events,
        AppEvent::ExperimentStarted {
            run_id: run.run_id,
            snapshot,
        },
        true,
    );
}

fn observe_ranges(
    ranges: &mut BTreeMap<String, (f64, f64)>,
    block: &core_types::ProcessedSignalBlock,
) {
    for channel in &block.raw_channels {
        for sample in &channel.samples {
            if sample.value.is_finite() {
                let range = ranges
                    .entry(channel.id.clone())
                    .or_insert((sample.value, sample.value));
                range.0 = range.0.min(sample.value);
                range.1 = range.1.max(sample.value);
            }
        }
    }
}

fn poll_preflight(
    run: &mut PreflightRun,
    config: &Config,
    events: &mpsc::SyncSender<AppEvent>,
) -> Result<()> {
    if let Some(subscription) = &run.runtime.subscription {
        while let Ok(block) = subscription.try_recv() {
            run.first_sample.get_or_insert_with(Instant::now);
            run.count += block
                .raw_channels
                .first()
                .map_or(0, |channel| channel.samples.len() as u64);
            observe_ranges(&mut run.ranges, &block);
            send_event(
                events,
                AppEvent::SignalBlock {
                    run_id: run.run_id,
                    block,
                },
                false,
            );
        }
    }
    let status = run
        .runtime
        .status
        .lock()
        .map_err(|_| "runtime status poisoned")?
        .clone();
    let elapsed = run
        .first_sample
        .map_or(0.0, |first| first.elapsed().as_secs_f64());
    let range_warning = run.ranges.values().any(|(min, max)| {
        max - min < 1e-9 || min.abs().max(max.abs()) > config.processing.expected_abs_max
    });
    let critical = status.fatal_error.is_some() || status.finished;
    let has_warnings = status.lost_samples > 0 || status.errors > 0 || range_warning;
    let mut warnings = Vec::new();
    if run.started.elapsed() > Duration::from_secs(5) && run.count == 0 {
        warnings.push("Данные пока не поступают".into());
    }
    if status.lost_samples > 0 {
        warnings.push("Обнаружены пропуски данных".into());
    }
    for (channel, (min, max)) in &run.ranges {
        if max - min < 1e-9 {
            warnings.push(format!("Канал {channel} имеет постоянный уровень"));
        }
        if min.abs().max(max.abs()) > config.processing.expected_abs_max {
            warnings.push(format!("Канал {channel}: превышен ожидаемый диапазон"));
        }
    }
    send_event(
        events,
        AppEvent::PreflightSnapshot(PreflightSnapshot {
            run_id: run.run_id,
            readiness: readiness(run.count, elapsed, critical, has_warnings),
            source: config.source.mode.clone(),
            ports: config.source.ports.clone(),
            channels: if run.ranges.is_empty() {
                config.source.serial_channel_tags.clone()
            } else {
                run.ranges.keys().cloned().collect()
            },
            nominal_rate_hz: config.source.sample_rate_hz,
            actual_rate_hz: run.count as f64 / elapsed.max(0.001),
            received_samples: run.count,
            lost_samples: status.lost_samples,
            errors: status.errors,
            ranges: run
                .ranges
                .iter()
                .map(|(channel, (min, max))| (channel.clone(), *min, *max))
                .collect(),
            warnings,
            fatal_error: status.fatal_error,
        }),
        false,
    );
    Ok(())
}

fn preflight_warnings(run: &PreflightRun, config: &Config) -> Vec<String> {
    let status = run
        .runtime
        .status
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let mut warnings = Vec::new();
    if status.lost_samples > 0 {
        warnings.push(format!("Preflight: пропуски: {}", status.lost_samples));
    }
    if status.errors > 0 {
        warnings.push(format!("Preflight: ошибки: {}", status.errors));
    }
    for (channel, (min, max)) in &run.ranges {
        if max - min < 1e-9 {
            warnings.push(format!(
                "Preflight: канал {channel} имеет постоянный уровень"
            ));
        }
        if min.abs().max(max.abs()) > config.processing.expected_abs_max {
            warnings.push(format!(
                "Preflight: канал {channel} превышает ожидаемый диапазон"
            ));
        }
    }
    warnings
}

fn start_recording(
    base: &Config,
    context: &SessionRun,
    index: usize,
    run_id: u64,
) -> Result<RecordingRun> {
    let entry = context
        .selection
        .queue
        .entry(index)
        .ok_or_else(|| format!("session: missing queue item {index}"))?;
    let mut config = base.clone();
    config.recording_dir = context.directory.to_string_lossy().into_owned();
    config.session.name = format!("{:02}-{}", index + 1, entry.protocol().id);
    let source = source::open(&config.source)?;
    let runtime = Runtime::start(config.clone(), source, false)?;
    if let Err(error) = runtime
        .commands
        .send(Command::StartRecording(RecordingRequest {
            session: config.session.clone(),
            directory: config.recording_dir.clone(),
            create_directory: true,
        }))
    {
        return Err(cleanup_recording_setup(runtime, error.to_string()));
    }
    let request = match experiment_controller::Request::from_entry(entry) {
        Ok(request) => request,
        Err(error) => return Err(cleanup_recording_setup(runtime, error)),
    };
    let (controller, worker) = match experiment_controller::start(
        request,
        runtime.status.clone(),
        runtime.commands.clone(),
        runtime.stop.clone(),
    ) {
        Ok(started) => started,
        Err(error) => return Err(cleanup_recording_setup(runtime, error)),
    };
    if let Err(error) = controller.commands.send(experiment::Control::Start) {
        let _ = controller.commands.send(experiment::Control::Cancel(
            "recording setup failed before experiment start".into(),
        ));
        let _ = worker.join();
        return Err(cleanup_recording_setup(runtime, error.to_string()));
    }
    Ok(RecordingRun {
        run_id,
        index,
        runtime,
        controller,
        worker,
        ranges: BTreeMap::new(),
    })
}

fn cleanup_recording_setup(runtime: Runtime, setup_error: String) -> String {
    match runtime.shutdown() {
        Ok(_) => setup_error,
        Err(cleanup_error) => format!(
            "{setup_error}; additionally failed to close recording runtime: {cleanup_error}"
        ),
    }
}

fn poll_recording(run: &mut RecordingRun, events: &mpsc::SyncSender<AppEvent>) -> Result<()> {
    if let Some(subscription) = &run.runtime.subscription {
        while let Ok(block) = subscription.try_recv() {
            observe_ranges(&mut run.ranges, &block);
            send_event(
                events,
                AppEvent::SignalBlock {
                    run_id: run.run_id,
                    block,
                },
                false,
            );
        }
    }
    let status = run
        .runtime
        .status
        .lock()
        .map_err(|_| "runtime status poisoned")?
        .clone();
    let snapshot = run
        .controller
        .snapshot
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .clone();
    let event = if snapshot.status == experiment::Status::Ready {
        AppEvent::ExperimentStarted {
            run_id: run.run_id,
            snapshot,
        }
    } else {
        AppEvent::ExperimentSnapshot {
            run_id: run.run_id,
            snapshot,
            recording_active: status.recording_active,
            rate_hz: status.rate_hz,
            lost_samples: status.lost_samples,
            errors: status.errors,
            ranges: run
                .ranges
                .iter()
                .map(|(channel, (min, max))| (channel.clone(), *min, *max))
                .collect(),
        }
    };
    send_event(events, event, false);
    Ok(())
}

fn start_replay(base: &Config, input: PathBuf, run_id: u64) -> Result<ReplayRun> {
    let prepared =
        storage::external::prepare(&input, &storage::external::Options::default(), base)?;
    let metadata = storage::read_metadata(&prepared.path)?;
    let mut config = metadata.config;
    config.source.mode = "replay".into();
    config.source.replay_path = prepared.path.to_string_lossy().into_owned();
    config.source.replay_speed = base.source.replay_speed;
    let source = source::open(&config.source)?;
    let runtime = Runtime::start(config, source, false)?;
    Ok(ReplayRun {
        run_id,
        runtime,
        _prepared: prepared,
    })
}

fn poll_replay(run: &mut ReplayRun, events: &mpsc::SyncSender<AppEvent>) -> Result<()> {
    if let Some(subscription) = &run.runtime.subscription {
        while let Ok(block) = subscription.try_recv() {
            send_event(
                events,
                AppEvent::SignalBlock {
                    run_id: run.run_id,
                    block,
                },
                false,
            );
        }
    }
    Ok(())
}

fn finish_recording(
    run: RecordingRun,
    context: &mut SessionRun,
    events: &mpsc::SyncSender<AppEvent>,
) -> Result<bool> {
    let mut outcome = ExecutionOutcome {
        warnings: if run.index == 0 {
            std::mem::take(&mut context.preflight_warnings)
        } else {
            Vec::new()
        },
        ..ExecutionOutcome::default()
    };
    let status_before = run
        .runtime
        .status
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .clone();
    if status_before.fatal_error.is_none() {
        let (reply, received) = mpsc::sync_channel(1);
        let _ = run.runtime.commands.send(Command::FlushRecording(reply));
        if let Ok(Err(error)) = received.recv_timeout(Duration::from_secs(5)) {
            outcome.warnings.push(error);
        }
    }
    outcome.recording_path = status_before
        .recording
        .as_ref()
        .and_then(|raw| Path::new(raw).parent().map(Path::to_path_buf));
    match run.worker.join() {
        Ok(Ok(sidecar)) => outcome.sidecar_path = Some(sidecar),
        Ok(Err(error)) => outcome.error = Some(error),
        Err(_) => outcome.error = Some("experiment worker panicked".into()),
    }
    let shutdown = run.runtime.shutdown();
    match shutdown {
        Ok(status) => {
            if let Some(error) = status.fatal_error {
                outcome.error.get_or_insert(error);
            }
            if status.lost_samples > 0 || status.errors > 0 {
                outcome.warnings.push(format!(
                    "За время записи: пропуски {}, ошибки {}",
                    status.lost_samples, status.errors
                ));
            }
        }
        Err(error) => {
            outcome.error.get_or_insert(error);
        }
    };
    context
        .session
        .commit_item(&context.directory, run.index, outcome)?;
    let item = item_snapshot(context, run.index);
    let failed = item.status == ItemStatus::Failed;
    let next_name = context
        .selection
        .queue
        .entry(run.index + 1)
        .map(|entry| entry.protocol().display_name.clone());
    send_event(
        events,
        AppEvent::SessionItemCommitted {
            run_id: run.run_id,
            item,
            next_name,
        },
        true,
    );
    Ok(failed)
}

fn fail_session_start(context: &mut SessionRun, index: usize, error: String) -> Result<()> {
    context.session.commit_item(
        &context.directory,
        index,
        ExecutionOutcome {
            error: Some(error),
            ..ExecutionOutcome::default()
        },
    )
}

fn item_snapshot(context: &SessionRun, index: usize) -> SessionItemSnapshot {
    let item = &context.session.experiments()[index];
    let path = context.directory.join(item.relative_path());
    SessionItemSnapshot {
        name: item.name().into(),
        status: item.status(),
        completed_trials: item.completed_trials(),
        total_trials: item.total_trials(),
        recording_path: path.join("metadata.json").is_file().then_some(path),
        warnings: item.warnings().to_vec(),
    }
}

fn finish_session_event(
    context: &mut SessionRun,
    run_id: u64,
    events: &mpsc::SyncSender<AppEvent>,
) -> Result<()> {
    context.session.finish(&context.directory)?;
    let items = (0..context.session.experiments().len())
        .map(|index| item_snapshot(context, index))
        .collect();
    send_event(
        events,
        AppEvent::SessionFinished {
            run_id,
            directory: context.directory.clone(),
            items,
        },
        true,
    );
    Ok(())
}

fn recording_path(context: &SessionRun, index: usize) -> Option<PathBuf> {
    item_snapshot(context, index).recording_path
}

fn run_analysis(
    config: &Config,
    input: PathBuf,
    output: PathBuf,
    events: &mpsc::SyncSender<AppEvent>,
) {
    let result = analysis::analyze(
        analysis::AnalysisInput { path: input },
        analysis::AnalysisOptions {
            output: Some(output),
            config: Some(config.clone()),
            ..analysis::AnalysisOptions::default()
        },
    );
    match result {
        Ok(bundle) => send_event(
            events,
            AppEvent::AnalysisFinished {
                path: bundle.directory().to_path_buf(),
            },
            true,
        ),
        Err(message) => send_event(events, AppEvent::AnalysisFailed { message }, true),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readiness_distinguishes_waiting_warning_and_critical_states() {
        assert_eq!(readiness(0, 8.0, false, false), PreflightReadiness::Waiting);
        assert_eq!(
            readiness(20, 2.9, false, false),
            PreflightReadiness::Waiting
        );
        assert_eq!(readiness(20, 3.0, false, false), PreflightReadiness::Ready);
        assert_eq!(readiness(20, 3.0, false, true), PreflightReadiness::Warning);
        assert_eq!(
            readiness(20, 3.0, true, false),
            PreflightReadiness::Critical
        );
    }

    #[test]
    fn manual_folder_validation_preserves_the_io_error() {
        let missing =
            std::env::temp_dir().join(format!("lemon-missing-folder-{}", std::process::id()));
        let error = tui::FolderAccess::validate_directory(&LocalFolderAccess, &missing)
            .expect_err("missing directory must fail");

        assert!(error.contains(&missing.display().to_string()));
        assert!(!error.contains("не существует или недоступен"));
    }

    #[test]
    fn live_launch_failure_happens_before_dashboard_and_preserves_settings() {
        let config = Config::default();
        assert_eq!(config.source.mode, "synthetic");
        let mut settings = Settings::default();
        let original = settings.clone();
        let error = run_dashboard(
            &config,
            DashboardRequest::Live,
            &mut settings,
            PathBuf::from("unused-settings.json"),
            PathBuf::from("unused-plugins.json"),
            "значение по умолчанию".into(),
            config.source.sample_rate_hz,
        )
        .expect_err("synthetic config cannot open live dashboard");

        assert!(error.contains("serial-конфигурацию"));
        assert_eq!(settings, original);
    }

    #[test]
    fn leaving_preflight_stops_temporary_runtime_and_emits_stopped() {
        let (actions_tx, actions_rx) = mpsc::sync_channel(8);
        let (events_tx, events_rx) = mpsc::sync_channel(64);
        let worker =
            std::thread::spawn(move || coordinator_loop(Config::default(), actions_rx, events_tx));
        actions_tx
            .send(UiAction::StartGuidedSession {
                selection: Selection {
                    queue: experiment::Queue::default(),
                    root: std::env::temp_dir(),
                    name: "preflight-test".into(),
                },
            })
            .expect("start preflight");
        let run_id = loop {
            match events_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("preflight event")
            {
                AppEvent::PreflightStarted { run_id } => break run_id,
                _ => continue,
            }
        };
        actions_tx
            .send(UiAction::ReturnToSaving)
            .expect("stop preflight");
        let stopped = loop {
            match events_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("preflight stop event")
            {
                AppEvent::PreflightStopped { run_id: stopped } => break stopped,
                _ => continue,
            }
        };
        assert_eq!(stopped, run_id);
        actions_tx.send(UiAction::Exit).expect("exit coordinator");
        worker.join().expect("coordinator thread").expect("cleanup");
    }
}
