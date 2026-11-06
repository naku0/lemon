use app::cli::{self, Action, Cli};
use core_types::{Command, Result, RuntimeStatus};
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, SyncSender},
        Arc, Mutex,
    },
    thread::{self, JoinHandle},
    time::Duration,
};

pub struct Request {
    protocol: experiment::Protocol,
    protocol_hash: String,
    plan: Vec<experiment::ResolvedTrial>,
    headless: bool,
}

pub struct Handle {
    pub snapshot: Arc<Mutex<experiment::Snapshot>>,
    pub commands: SyncSender<experiment::Control>,
}

impl Request {
    pub fn from_entry(entry: &experiment::Entry) -> Result<Self> {
        Ok(Self {
            protocol: entry.protocol().clone(),
            protocol_hash: entry.hash().to_string(),
            plan: entry.protocol().resolve()?,
            headless: false,
        })
    }
    /// Resolve an experiment command before the runtime starts.
    pub fn from_cli(cli: &mut Cli) -> Result<Option<Self>> {
        let Some(Action::Experiment {
            command:
                cli::ExperimentAction::Run {
                    protocol,
                    demo,
                    time_scale,
                    ..
                },
        }) = &cli.command
        else {
            return Ok(None);
        };
        if *time_scale != 1.0 && !(*demo && cli.headless) {
            return Err("experiment: --time-scale is restricted to --demo --headless".into());
        }
        let (loaded, protocol_hash) = experiment::Protocol::load(protocol)?;
        let protocol = loaded.scaled(*time_scale)?;
        let plan = protocol.resolve()?;
        cli.record = true;
        Ok(Some(Self {
            protocol,
            protocol_hash,
            plan,
            headless: cli.headless,
        }))
    }
}

/// Bridge the pure experiment engine to the runtime event stream and sidecar.
pub fn start(
    request: Request,
    runtime_status: Arc<Mutex<RuntimeStatus>>,
    runtime_commands: SyncSender<Command>,
    stop: Arc<AtomicBool>,
) -> Result<(Handle, JoinHandle<Result<PathBuf>>)> {
    let engine = experiment::Engine::new(request.protocol.clone(), request.plan.clone())?;
    let snapshot = Arc::new(Mutex::new(engine.snapshot()));
    let snapshot_worker = snapshot.clone();
    let (control_tx, control_rx) = mpsc::sync_channel(16);
    if request.headless {
        control_tx
            .try_send(experiment::Control::Start)
            .map_err(|e| format!("experiment/start: {e}"))?;
    }
    let handle = Handle {
        snapshot,
        commands: control_tx,
    };
    let worker = thread::spawn(move || {
        let result = (|| -> Result<PathBuf> {
            let mut engine = engine;
            let mut sidecar = experiment::ExperimentSidecar::new(
                &request.protocol,
                request.protocol_hash,
                request.plan,
            );
            let recording_directory = loop {
                if stop.load(Ordering::Relaxed) {
                    return Err(
                        "experiment: recording stopped before session directory was available"
                            .into(),
                    );
                }
                let (path, fatal_error) = {
                    let status = runtime_status
                        .lock()
                        .unwrap_or_else(|poison| poison.into_inner());
                    (status.recording.clone(), status.fatal_error.clone())
                };
                if let Some(path) = path {
                    let raw = PathBuf::from(path);
                    break raw
                        .parent()
                        .map(PathBuf::from)
                        .ok_or("experiment: invalid recording path")?;
                }
                if let Some(error) = fatal_error {
                    return Err(format!(
                        "experiment: runtime failed before session directory was available: {error}"
                    ));
                }
                thread::sleep(Duration::from_millis(5));
            };
            let mut sidecar_path = sidecar.write_atomic(&recording_directory)?;
            let publish = |events: Vec<core_types::Event>,
                           sidecar: &mut experiment::ExperimentSidecar,
                           path: &mut PathBuf,
                           require_runtime: bool|
             -> Result<()> {
                let mut command_error = None;
                for event in events {
                    if request.headless {
                        println!(
                            "{} ns | {} | {}",
                            event.timestamp_ns, event.kind, event.text
                        );
                    }
                    if require_runtime
                        && runtime_commands
                            .send(Command::StructuredEvent(event.clone()))
                            .is_err()
                        && !stop.load(Ordering::Relaxed)
                    {
                        command_error = Some("experiment: runtime command channel closed");
                    }
                    if event.kind == "ExperimentStart" {
                        sidecar.started_at_timestamp_ns = Some(event.timestamp_ns);
                    }
                    if matches!(
                        event.kind.as_str(),
                        "ExperimentEnd" | "ExperimentCancelled" | "ExperimentFailed"
                    ) {
                        sidecar.ended_at_timestamp_ns = Some(event.timestamp_ns);
                    }
                    sidecar.events.push(event);
                }
                *path = sidecar.write_atomic(&recording_directory)?;
                if command_error.is_some()
                    && runtime_status
                        .lock()
                        .unwrap_or_else(|poison| poison.into_inner())
                        .fatal_error
                        .is_some()
                {
                    command_error = None;
                }
                command_error.map_or(Ok(()), |error| Err(error.into()))
            };
            loop {
                let (now_ns, fatal_error) = {
                    let status = runtime_status
                        .lock()
                        .unwrap_or_else(|poison| poison.into_inner());
                    (status.now_ns, status.fatal_error.clone())
                };
                if let Some(reason) = fatal_error {
                    if !matches!(
                        engine.snapshot().status,
                        experiment::Status::Completed
                            | experiment::Status::Cancelled
                            | experiment::Status::Failed
                    ) {
                        sidecar.failure_reason = Some(reason.clone());
                        let event = engine.fail(now_ns, &reason)?;
                        publish(vec![event], &mut sidecar, &mut sidecar_path, false)?;
                    }
                    sidecar.status = "failed".into();
                    sidecar.failure_reason.get_or_insert(reason);
                    sidecar.ended_at_timestamp_ns = Some(now_ns);
                    sidecar.write_atomic(&recording_directory)?;
                    *snapshot_worker
                        .lock()
                        .unwrap_or_else(|poison| poison.into_inner()) = engine.snapshot();
                    return Ok(sidecar_path);
                }
                while let Ok(control) = control_rx.try_recv() {
                    let events = match control {
                        experiment::Control::Start => {
                            if engine.snapshot().status == experiment::Status::Ready {
                                engine.start(now_ns)?
                            } else {
                                Vec::new()
                            }
                        }
                        experiment::Control::PauseResume => {
                            if engine.snapshot().status == experiment::Status::Paused {
                                vec![engine.resume(now_ns)?]
                            } else if matches!(
                                engine.snapshot().status,
                                experiment::Status::Preparation
                                    | experiment::Status::Baseline
                                    | experiment::Status::Cue
                                    | experiment::Status::Task
                                    | experiment::Status::Rest
                            ) {
                                vec![engine.pause(now_ns)?]
                            } else {
                                Vec::new()
                            }
                        }
                        experiment::Control::Cancel(reason) => {
                            if matches!(
                                engine.snapshot().status,
                                experiment::Status::Completed
                                    | experiment::Status::Cancelled
                                    | experiment::Status::Failed
                            ) {
                                Vec::new()
                            } else {
                                sidecar.cancellation_reason = Some(reason.clone());
                                vec![engine.cancel(now_ns, &reason)?]
                            }
                        }
                    };
                    publish(events, &mut sidecar, &mut sidecar_path, true)?;
                }
                let events = engine.tick(now_ns);
                if !events.is_empty() {
                    publish(events, &mut sidecar, &mut sidecar_path, true)?;
                }
                let current = engine.snapshot();
                *snapshot_worker
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner()) = current.clone();
                if matches!(
                    current.status,
                    experiment::Status::Completed | experiment::Status::Cancelled
                ) {
                    sidecar.status = match current.status {
                        experiment::Status::Completed => "completed",
                        _ => "cancelled",
                    }
                    .into();
                    sidecar.write_atomic(&recording_directory)?;
                    return Ok(sidecar_path);
                }
                if stop.load(Ordering::Relaxed) {
                    if !matches!(current.status, experiment::Status::Ready) {
                        let reason = "LEMON stopped before protocol completion";
                        sidecar.cancellation_reason = Some(reason.to_string());
                        if let Ok(event) = engine.cancel(now_ns, reason) {
                            publish(vec![event], &mut sidecar, &mut sidecar_path, true)?;
                        }
                    }
                    sidecar.status = "cancelled".into();
                    sidecar.ended_at_timestamp_ns = Some(now_ns);
                    sidecar.write_atomic(&recording_directory)?;
                    return Ok(sidecar_path);
                }
                thread::sleep(Duration::from_millis(10));
            }
        })();
        if result.is_err() {
            snapshot_worker
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .status = experiment::Status::Failed;
            stop.store(true, Ordering::Relaxed);
        }
        result
    });
    Ok((handle, worker))
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_types::{SessionConfig, SourceConfig};
    use experiment::{Entry, ExecutionOutcome, ItemStatus, Queue, Session};
    use std::fs;
    use std::time::{Instant, SystemTime, UNIX_EPOCH};

    fn protocol() -> experiment::Protocol {
        serde_json::from_value(serde_json::json!({
            "schema_version": 1,
            "id": "failure-test",
            "display_name": "Failure test",
            "description": "Synthetic controller failure",
            "preparation_seconds": 0.0,
            "randomization": {
                "mode": "fixed",
                "avoid_immediate_repeats": false
            },
            "trials": [{
                "condition": "test",
                "label": "Test",
                "repetitions": 1,
                "baseline_seconds": 30.0,
                "cue_seconds": 1.0,
                "task_seconds": 1.0,
                "rest_seconds": 1.0
            }]
        }))
        .expect("protocol")
    }

    #[test]
    fn fatal_runtime_finishes_worker_sidecar_and_session_item() {
        let root = std::env::temp_dir().join(format!(
            "lemon-controller-failure-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        let protocol = protocol();
        let plan = protocol.resolve().expect("plan");
        let entry = Entry::new(
            root.join("protocol.json"),
            protocol.clone(),
            "sha256:test".into(),
            plan.len(),
            33.0,
        );
        let mut queue = Queue::default();
        queue.add(entry.clone());
        queue.add(entry);
        let (mut session, session_directory) = Session::create(
            &root,
            "session",
            &queue,
            SourceConfig::default(),
            SessionConfig::default(),
        )
        .expect("session");
        let recording = session_directory.join("runtime-recording");
        fs::create_dir(&recording).expect("recording directory");
        fs::write(recording.join("raw.csv"), b"timestamp_ns,A0\n0,1\n").expect("raw");

        let status = Arc::new(Mutex::new(RuntimeStatus {
            recording: Some(recording.join("raw.csv").display().to_string()),
            recording_active: true,
            now_ns: 1_000_000,
            ..RuntimeStatus::default()
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let (runtime_commands, _runtime_receiver) = mpsc::sync_channel(16);
        let request = Request {
            protocol,
            protocol_hash: "sha256:test".into(),
            plan,
            headless: false,
        };
        let (ui, worker) =
            start(request, status.clone(), runtime_commands, stop.clone()).expect("controller");
        ui.commands
            .send(experiment::Control::Start)
            .expect("start experiment");
        let start_deadline = Instant::now() + Duration::from_secs(1);
        while ui
            .snapshot
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .status
            == experiment::Status::Ready
            && Instant::now() < start_deadline
        {
            thread::sleep(Duration::from_millis(5));
        }
        {
            let mut runtime = status.lock().unwrap_or_else(|poison| poison.into_inner());
            runtime.now_ns = 2_000_000;
            runtime.fatal_error = Some("source: simulated failure".into());
        }

        let deadline = Instant::now() + Duration::from_secs(1);
        while !worker.is_finished() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        if !worker.is_finished() {
            stop.store(true, Ordering::Relaxed);
            let _ = worker.join();
            panic!("controller did not finish after fatal runtime error");
        }
        let sidecar_path = worker.join().expect("worker thread").expect("sidecar path");
        let sidecar = experiment::ExperimentSidecar::read(&sidecar_path).expect("valid sidecar");
        assert_eq!(sidecar.status, "failed");
        assert_eq!(
            sidecar.failure_reason.as_deref(),
            Some("source: simulated failure")
        );
        assert_eq!(sidecar.ended_at_timestamp_ns, Some(2_000_000));
        assert!(sidecar
            .events
            .iter()
            .any(|event| event.kind == "ExperimentStart"));
        assert!(sidecar
            .events
            .iter()
            .any(|event| event.kind == "ExperimentFailed"));
        assert_eq!(
            ui.snapshot
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .status,
            experiment::Status::Failed
        );

        session
            .commit_item(
                &session_directory,
                0,
                ExecutionOutcome {
                    recording_path: Some(recording),
                    sidecar_path: Some(sidecar_path),
                    error: Some("source: simulated failure".into()),
                    warnings: Vec::new(),
                },
            )
            .expect("commit failure");
        assert_eq!(session.experiments()[0].status(), ItemStatus::Failed);
        assert!(session_directory
            .join(session.experiments()[0].relative_path())
            .join("raw.csv")
            .is_file());
        assert!(session.experiments()[0]
            .warnings()
            .iter()
            .any(|warning| warning.contains("simulated failure")));
        assert_eq!(session.experiments()[1].status(), ItemStatus::NotStarted);
        let persisted: Session = serde_json::from_slice(
            &fs::read(session_directory.join("session.json")).expect("session.json"),
        )
        .expect("persisted session");
        assert_eq!(persisted.experiments()[0].status(), ItemStatus::Failed);
        assert_eq!(persisted.experiments()[1].status(), ItemStatus::NotStarted);
        fs::remove_dir_all(root).expect("remove test directory");
    }
}
