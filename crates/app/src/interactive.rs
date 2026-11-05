//! Interactive session coordinator; each item uses the ordinary runtime/engine.
use crate::experiment_controller;
use app::Runtime;
use core_types::{Broadcast, Command, Config, RecordingRequest, Result, RuntimeStatus};
use experiment::{self, Entry, ExecutionOutcome, ItemStatus, Session};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::{atomic::AtomicBool, Arc},
    time::{Duration, Instant},
};
use tui::{
    settings::Settings, ActiveConfigurationOwned, KeyCode, Selection, SessionScreen,
    TerminalPresentation, UiAction, UiOptions,
};

struct LocalFolderAccess;

impl tui::FolderAccess for LocalFolderAccess {
    fn directories(&self, root: &Path) -> Result<Vec<PathBuf>> {
        let mut directories = fs::read_dir(root)
            .map_err(|error| error.to_string())?
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PreflightDecision {
    Start,
    Back,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Readiness {
    Waiting,
    Ready,
    Warning,
    Critical,
}

fn readiness(count: u64, elapsed: f64, critical: bool, has_warnings: bool) -> Readiness {
    if critical {
        Readiness::Critical
    } else if count == 0 || elapsed < 3.0 {
        Readiness::Waiting
    } else if has_warnings {
        Readiness::Warning
    } else {
        Readiness::Ready
    }
}

fn preflight(
    runtime: &mut Runtime,
    config: &Config,
    warnings: &mut Vec<String>,
    settings: &Settings,
) -> Result<PreflightDecision> {
    let mut screen = SessionScreen::open(settings)?;
    let started = Instant::now();
    let mut first = None;
    let mut count = 0u64;
    let mut ranges = BTreeMap::<String, (f64, f64)>::new();
    loop {
        if let Some(sub) = &runtime.subscription {
            while let Ok(block) = sub.try_recv() {
                first.get_or_insert_with(Instant::now);
                count += block
                    .raw_channels
                    .first()
                    .map_or(0, |c| c.samples.len() as u64);
                for channel in &block.raw_channels {
                    for sample in &channel.samples {
                        if sample.value.is_finite() {
                            let r = ranges
                                .entry(channel.id.clone())
                                .or_insert((sample.value, sample.value));
                            r.0 = r.0.min(sample.value);
                            r.1 = r.1.max(sample.value);
                        }
                    }
                }
            }
        }
        let status = runtime
            .status
            .lock()
            .map_err(|_| "runtime status poisoned")?
            .clone();
        let elapsed = first.map_or(0., |t| Instant::now().duration_since(t).as_secs_f64());
        let critical = status.fatal_error.is_some() || status.finished;
        let has_warnings = status.lost_samples > 0
            || status.errors > 0
            || ranges.values().any(|(min, max)| {
                max - min < 1e-9 || min.abs().max(max.abs()) > config.processing.expected_abs_max
            });
        let readiness = readiness(count, elapsed, critical, has_warnings);
        let flow_state = if critical {
            "Невозможно начать запись"
        } else if count == 0 {
            "Поток ещё не обнаружен"
        } else if status.lost_samples > 0 {
            "Обнаружены пропуски данных"
        } else {
            "Данные поступают"
        };
        let ports = if config.source.ports.is_empty() {
            "не указаны".into()
        } else {
            config.source.ports.join(", ")
        };
        let channel_names = if ranges.is_empty() {
            config.source.serial_channel_tags.join(", ")
        } else {
            ranges.keys().cloned().collect::<Vec<_>>().join(", ")
        };
        let mut body=format!("{flow_state}\n\nИсточник: {}\nПорты: {ports}\nКаналы: {}\nНоминальная частота: {:.3} Гц\nФактическая скорость приёма: {:.1} кадров/с\nНаблюдение: {:.1} с · принято кадров: {count}\nПропуски: {} · ошибки: {}\n\n",config.source.mode,if channel_names.is_empty(){"ожидание данных"}else{&channel_names},config.source.sample_rate_hz,count as f64/elapsed.max(0.001),elapsed,status.lost_samples,status.errors);
        for (channel, (min, max)) in &ranges {
            body.push_str(&format!(
                "Канал {channel}: {min:.2} … {max:.2}{}{}\n",
                if max - min < 1e-9 {
                    " — постоянный уровень"
                } else {
                    ""
                },
                if min.abs().max(max.abs()) > config.processing.expected_abs_max {
                    " — превышен ожидаемый диапазон"
                } else {
                    ""
                }
            ));
        }
        if let Some(error) = &status.fatal_error {
            body.push_str(&format!(
                "\nИсточник недоступен: {error}. Проверьте конфигурацию и подключение."
            ));
        } else if elapsed == 0. && started.elapsed().as_secs() > 5 {
            body.push_str("\nДанные пока не поступают. Проверьте подключение и конфигурацию.");
        } else if matches!(readiness, Readiness::Ready | Readiness::Warning) {
            body.push_str("\nПроверка потока завершена. Предупреждения можно принять. Это не оценка физиологического качества EEG.");
        }
        let action = match readiness {
            Readiness::Critical => "Старт недоступен. Исправьте ошибку или вернитесь назад.",
            Readiness::Waiting => "Подождите минимум 3 секунды поступающего потока.",
            Readiness::Warning => "[Enter] Начать несмотря на предупреждения",
            Readiness::Ready => "[Enter] Начать запись",
        };
        match screen.show(
            "Шаг 3 из 4 · Готовность оборудования",
            &body,
            &format!("{action}\n[Esc/←] Вернуться к сохранению"),
        )? {
            Some(KeyCode::Enter) if matches!(readiness, Readiness::Ready | Readiness::Warning) => {
                if status.lost_samples > 0 {
                    warnings.push(format!(
                        "Preflight: обнаружено потерянных отсчётов: {}",
                        status.lost_samples
                    ));
                }
                if status.errors > 0 {
                    warnings.push(format!(
                        "Preflight: источник сообщил ошибок: {}",
                        status.errors
                    ));
                }
                for (channel, (min, max)) in &ranges {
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
                return Ok(PreflightDecision::Start);
            }
            Some(KeyCode::Esc | KeyCode::Left) => return Ok(PreflightDecision::Back),
            _ => {}
        }
    }
}

pub fn run(
    config: Config,
    settings: Settings,
    settings_path: PathBuf,
    directory: Option<PathBuf>,
    config_file: String,
) -> Result<()> {
    let directory = protocols(directory, &settings_path)?;
    let channel_names = if config.source.serial_channel_tags.is_empty() {
        (0..config.source.channels)
            .map(|index| format!("ch{index}"))
            .collect::<Vec<_>>()
    } else {
        config.source.serial_channel_tags.clone()
    };
    let mut broadcast = Broadcast::default();
    let subscription = broadcast.subscribe(1);
    let (commands, _) = std::sync::mpsc::sync_channel(1);
    let stop = Arc::new(AtomicBool::new(false));
    let exit = tui::run(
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
            plugin_registry_path: plugins::default_registry_path().map_err(|e| e.to_string())?,
            experiment: None,
            presentation: TerminalPresentation::Inline,
            guided: Some(tui::GuidedOptions {
                protocols_directory: directory,
                output_root: PathBuf::from(&config.recording_dir),
                demo: config.source.mode == "synthetic",
                configuration: ActiveConfigurationOwned {
                    file: config_file,
                    source: config.source.mode.clone(),
                    ports: config.source.ports.clone(),
                    channels: channel_names,
                    sample_rate_hz: config.source.sample_rate_hz,
                },
                folder_access: Arc::new(LocalFolderAccess),
            }),
        },
    )?;
    match exit.action {
        UiAction::StartGuidedSession { selection } => {
            conduct(config, exit.settings, settings_path, selection)
        }
        UiAction::OpenReplay => {
            println!("{}", external_action_guidance(UiAction::OpenReplay));
            Ok(())
        }
        UiAction::OpenAnalyze => {
            println!("{}", external_action_guidance(UiAction::OpenAnalyze));
            Ok(())
        }
        UiAction::OpenPlugins | UiAction::OpenSettings | UiAction::Exit => Ok(()),
    }
}

fn external_action_guidance(action: UiAction) -> &'static str {
    match action {
        UiAction::OpenReplay => {
            "Воспроизведение не запущено: выберите запись командой `lemon run replay <INPUT>`."
        }
        UiAction::OpenAnalyze => {
            "Анализ не запущен: выберите запись командой `lemon run analyze <INPUT> --output <OUTPUT>`."
        }
        _ => "Действие не требует отдельного запуска.",
    }
}

fn conduct(
    config: Config,
    settings: Settings,
    settings_path: PathBuf,
    mut selection: Selection,
) -> Result<()> {
    let mut preflight_warnings = Vec::new();
    loop {
        let mut runtime = Runtime::start(config.clone(), source::open(&config.source)?, false)?;
        preflight_warnings.clear();
        let decision = preflight(&mut runtime, &config, &mut preflight_warnings, &settings);
        let shutdown = runtime.shutdown();
        let decision = decision?;
        shutdown?;
        if decision == PreflightDecision::Start {
            break;
        }
        let Some(updated) = tui::revise_saving(selection, &settings)? else {
            return Ok(());
        };
        selection = updated;
    }
    let (mut session, session_dir) = Session::create(
        &selection.root,
        &selection.name,
        &selection.queue,
        config.source.clone(),
        config.session.clone(),
    )?;
    let result = (|| -> Result<()> {
        for (index, entry) in selection.queue.entries().iter().enumerate() {
            let mut current = config.clone();
            current.recording_dir = session_dir.to_string_lossy().into_owned();
            current.session.name = format!("{:02}-{}", index + 1, entry.protocol().id);
            let warnings = if index == 0 {
                std::mem::take(&mut preflight_warnings)
            } else {
                Vec::new()
            };
            let outcome = execute(&current, &settings, &settings_path, entry, warnings);
            session.commit_item(&session_dir, index, outcome)?;
            let item = &session.experiments()[index];
            if matches!(item.status(), ItemStatus::Failed | ItemStatus::Aborted) {
                break;
            }
            if index + 1 < selection.queue.len() {
                let mut screen = SessionScreen::open(&settings)?;
                let next = selection.queue.entry(index + 1).expect("next queue entry");
                let body=format!("{}\nСтатус: {:?}\nСохранены завершённые подходы: {} / {}\nНезавершённые: {}\nЗапись закрыта и сохранена: {}\n\nСледующий: {}",item.name(),item.status(),item.completed_trials(),item.total_trials(),item.total_trials().saturating_sub(item.completed_trials()),session_dir.join(item.relative_path()).display(),next.protocol().display_name);
                let proceed = loop {
                    match screen.show(
                        "Задание завершено",
                        &body,
                        "[Enter] Продолжить к следующему заданию   [Esc] Завершить сессию",
                    )? {
                        Some(KeyCode::Enter) => break true,
                        Some(KeyCode::Esc) => break false,
                        _ => {}
                    }
                };
                if !proceed {
                    break;
                }
            }
        }
        Ok(())
    })();
    session.finish(&session_dir)?;
    result?;
    let mut screen = SessionScreen::open(&settings)?;
    let mut selected = 0usize;
    let mut message = String::new();
    loop {
        let body = format!(
            "{}\n{message}\n\n{}",
            session_dir.display(),
            session
                .experiments()
                .iter()
                .enumerate()
                .map(|(i, e)| format!(
                    "{} {}: {:?} — {}/{}\n{}\n{}",
                    if i == selected { ">" } else { " " },
                    e.name(),
                    e.status(),
                    e.completed_trials(),
                    e.total_trials(),
                    session_dir.join(e.relative_path()).display(),
                    e.warnings().join("\n")
                ))
                .collect::<Vec<_>>()
                .join("\n")
        );
        match screen.show(
            "Сессия завершена и сохранена",
            &body,
            "[↑/↓] Выбрать запись   [O] Открыть запись   [A] Запустить анализ   [Esc] Закрыть",
        )? {
            Some(KeyCode::Esc) => return Ok(()),
            Some(KeyCode::Up) => selected = selected.saturating_sub(1),
            Some(KeyCode::Down) => selected = (selected + 1).min(session.experiments().len() - 1),
            Some(KeyCode::Char(c @ ('o' | 'O' | 'a' | 'A'))) => {
                let path = session_dir.join(session.experiments()[selected].relative_path());
                if !path.join("metadata.json").is_file() {
                    message = "У этого эксперимента нет сохранённой записи.".into();
                    continue;
                }
                drop(screen);
                let mode = if matches!(c, 'a' | 'A') {
                    "analyze"
                } else {
                    "replay"
                };
                let mut command =
                    std::process::Command::new(std::env::current_exe().map_err(|e| e.to_string())?);
                command.args(["run", mode]).arg(&path);
                if mode == "analyze" {
                    command.arg("--output").arg(session_dir.join(format!(
                        "analysis-{}-{}",
                        selected + 1,
                        experiment::now_ms()
                    )));
                }
                let result = command.status();
                message = format!("{mode}: {result:?}");
                screen = SessionScreen::open(&settings)?;
            }
            _ => {}
        }
    }
}

fn execute(
    config: &Config,
    settings: &Settings,
    settings_path: &Path,
    entry: &Entry,
    warnings: Vec<String>,
) -> ExecutionOutcome {
    let mut outcome = ExecutionOutcome {
        warnings,
        ..ExecutionOutcome::default()
    };
    let source = match source::open(&config.source) {
        Ok(source) => source,
        Err(error) => {
            outcome.error = Some(error);
            return outcome;
        }
    };
    let mut runtime = match Runtime::start(config.clone(), source, false) {
        Ok(runtime) => runtime,
        Err(error) => {
            outcome.error = Some(error);
            return outcome;
        }
    };
    let result = (|| -> Result<PathBuf> {
        runtime
            .commands
            .send(Command::StartRecording(RecordingRequest {
                session: config.session.clone(),
                directory: config.recording_dir.clone(),
                create_directory: true,
            }))
            .map_err(|e| e.to_string())?;
        let wait = Instant::now();
        let path = loop {
            let status = runtime
                .status
                .lock()
                .map_err(|_| "status poisoned")?
                .clone();
            if let Some(error) = status.fatal_error {
                return Err(error);
            }
            if status.recording_active {
                if let Some(raw) = status.recording {
                    break PathBuf::from(raw)
                        .parent()
                        .ok_or("invalid raw path")?
                        .to_path_buf();
                }
            }
            if wait.elapsed() > Duration::from_secs(5) {
                return Err(
                    "Не удалось начать запись. Проверьте права на папку и свободное место.".into(),
                );
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        outcome.recording_path = Some(path);
        let (mut ui, worker) = experiment_controller::start(
            experiment_controller::Request::from_entry(entry)?,
            runtime.status.clone(),
            runtime.commands.clone(),
            runtime.stop.clone(),
        )?;
        ui.managed_session = true;
        let control = ui.commands.clone();
        let ui_result = tui::run(
            config,
            &[],
            runtime.subscription.take().ok_or("missing subscription")?,
            runtime.commands.clone(),
            runtime.status.clone(),
            runtime.stop.clone(),
            UiOptions {
                settings: settings.clone(),
                settings_path: settings_path.to_path_buf(),
                interrupt: Arc::new(AtomicBool::new(false)),
                data_directory_locked: true,
                experiment_directory: config.recording_dir.clone(),
                experiment_session_name: config.session.name.clone(),
                plugin_registry_path: plugins::default_registry_path()
                    .map_err(|e| e.to_string())?,
                experiment: Some(ui),
                presentation: TerminalPresentation::Inline,
                guided: None,
            },
        );
        let _ = control.send(experiment::Control::Cancel(
            "Завершено пользователем".into(),
        ));
        let worker_result = worker.join().map_err(|_| "experiment worker panicked")?;
        ui_result?;
        let sidecar_path = worker_result?;
        // The engine publishes asynchronously. Flush/ack the command queue before
        // stopping acquisition, otherwise the last phase markers can race shutdown.
        let fatal = runtime
            .status
            .lock()
            .map_err(|_| "status poisoned")?
            .fatal_error
            .is_some();
        if !fatal {
            let (reply, received) = std::sync::mpsc::sync_channel(1);
            runtime
                .commands
                .send(Command::FlushRecording(reply))
                .map_err(|e| e.to_string())?;
            received
                .recv_timeout(Duration::from_secs(5))
                .map_err(|e| format!("Не подтверждено сохранение маркеров: {e}"))??;
        }
        Ok(sidecar_path)
    })();
    let shutdown = runtime.shutdown();
    if let Ok(status) = &shutdown {
        if status.lost_samples > 0 || status.errors > 0 {
            outcome.warnings.push(format!(
                "За время записи: пропуски {}, ошибки {}",
                status.lost_samples, status.errors
            ));
        }
    }
    match result {
        Ok(sidecar_path) => outcome.sidecar_path = Some(sidecar_path),
        Err(error) => outcome.error = Some(error),
    }
    match shutdown {
        Ok(status) => {
            if let Some(error) = status.fatal_error {
                if outcome.error.is_none() {
                    outcome.error = Some(error);
                } else if !outcome.warnings.iter().any(|warning| warning == &error) {
                    outcome.warnings.push(error);
                }
            }
        }
        Err(error) => {
            if outcome.error.is_none() {
                outcome.error = Some(error);
            } else {
                outcome.warnings.push(error);
            }
        }
    }
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readiness_distinguishes_waiting_warning_and_critical_states() {
        assert_eq!(readiness(0, 8.0, false, false), Readiness::Waiting);
        assert_eq!(readiness(20, 2.9, false, false), Readiness::Waiting);
        assert_eq!(readiness(20, 3.0, false, false), Readiness::Ready);
        assert_eq!(readiness(20, 3.0, false, true), Readiness::Warning);
        assert_eq!(readiness(20, 3.0, true, false), Readiness::Critical);
    }

    #[test]
    fn replay_and_analyze_actions_explain_the_required_input() {
        assert!(external_action_guidance(UiAction::OpenReplay).contains("lemon run replay <INPUT>"));
        assert!(
            external_action_guidance(UiAction::OpenAnalyze).contains("lemon run analyze <INPUT>")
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
}
