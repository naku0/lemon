//! Prepare a deterministic, lossless window stream for session analysis.
use crate::replay_windows::{self, Windows};
use core_types::Result;
use plugins::live::{WindowData, WindowFrame, WindowRequest};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{BufReader, BufWriter, Read, Write},
    path::{Path, PathBuf},
};

/// Options already resolved from a cartridge's declared requirements.
pub struct PrepareOptions {
    pub session: PathBuf,
    /// A new directory reserved for the prepared input.
    pub output: PathBuf,
    pub run_id: String,
    pub windows: WindowRequest,
    pub markers_required: bool,
}

/// Hashes are returned for verification after the external process exits.
#[derive(Debug)]
pub struct PreparedWindows {
    pub directory: PathBuf,
    pub source_sha256: BTreeMap<String, String>,
    pub windows_sha256: String,
    pub manifest_sha256: String,
    pub markers_sha256: Option<String>,
    pub accepted: u64,
    pub rejected: u64,
}

/// Re-read and compare the files used for preparation.
pub fn verify_unchanged(session: &Path, prepared: &PreparedWindows) -> Result<()> {
    for (name, expected) in &prepared.source_sha256 {
        if hash_file(&session.join(name))? != *expected {
            return Err(format!("Исходная запись изменилась: {name}"));
        }
    }
    for (name, expected) in [
        ("manifest.json", &prepared.manifest_sha256),
        ("windows.ndjson", &prepared.windows_sha256),
    ] {
        if hash_file(&prepared.directory.join(name))? != *expected {
            return Err(format!("Подготовленный вход изменился: {name}"));
        }
    }
    if let Some(expected) = &prepared.markers_sha256 {
        if hash_file(&prepared.directory.join("markers.ndjson"))? != *expected {
            return Err("Подготовленные маркеры изменились".into());
        }
    }
    Ok(())
}

pub fn prepare(options: &PrepareOptions) -> Result<PreparedWindows> {
    if options.run_id.trim().is_empty()
        || options.run_id.chars().count() > 128
        || options.run_id.chars().any(char::is_control)
    {
        return Err("Некорректный идентификатор прогона".into());
    }
    let session = fs::canonicalize(&options.session)
        .map_err(|error| format!("Открыть запись {}: {error}", options.session.display()))?;
    // Hash everything consumed before opening any output files.
    let mut source_sha256 = BTreeMap::new();
    for name in ["metadata.json", "raw.csv", "events.csv"] {
        source_sha256.insert(name.to_string(), hash_file(&session.join(name))?);
    }

    let mut reader = storage::SessionReader::open(&session)?;
    let metadata = reader.metadata().clone();
    let mut config = metadata.config.clone();
    config.source.units = metadata.units.clone();
    config.validate()?;
    let window_input =
        replay_windows::input(&config, options.windows.clone(), &metadata.channel_ids)?;

    let mut marker_count = 0u64;
    let mut event_reader = storage::EventReader::open(&session)?;
    while let Some(event) = event_reader.next_event()? {
        if is_marker(&event.kind) {
            marker_count += 1;
        }
    }
    if options.markers_required && marker_count == 0 {
        return Err("Запись не содержит обязательных маркеров".into());
    }
    if options.output.exists() {
        return Err(format!(
            "Каталог входа уже существует: {}",
            options.output.display()
        ));
    }
    let parent = options
        .output
        .parent()
        .ok_or("Некорректный каталог входа")?;
    let parent = fs::canonicalize(parent).map_err(|error| format!("Каталог входа: {error}"))?;
    let output_name = options
        .output
        .file_name()
        .ok_or("Некорректный каталог входа")?;
    let target = parent.join(output_name);
    if target.starts_with(&session) || session.starts_with(&target) {
        return Err("Каталог входа пересекается с исходной записью".into());
    }
    fs::create_dir(&options.output).map_err(|error| format!("Создать каталог входа: {error}"))?;
    match write_input(
        options,
        &session,
        &mut reader,
        config,
        window_input,
        source_sha256,
    ) {
        Ok(prepared) => Ok(prepared),
        Err(error) => {
            let _ = fs::remove_dir_all(&options.output);
            Err(error)
        }
    }
}

fn write_input(
    options: &PrepareOptions,
    session: &Path,
    reader: &mut storage::SessionReader,
    config: core_types::Config,
    window_input: plugins::live::WindowInput,
    source_sha256: BTreeMap<String, String>,
) -> Result<PreparedWindows> {
    let path = options.output.join("windows.ndjson");
    let file = File::create(&path).map_err(|error| format!("Создать windows.ndjson: {error}"))?;
    let mut writer = BufWriter::new(file);
    let mut processor = processing::Processor::new(&config)?;
    let mut builder: Option<Windows> = None;
    let mut accepted = 0u64;
    let mut rejected = 0u64;
    let mut write_error = None;
    let mut save = |window: WindowFrame| {
        if write_error.is_some() {
            return;
        }
        let mut row = serde_json::json!({
            "run_id": options.run_id,
            "frame_id": window.frame,
            "start_ns": window.start_ns,
            "end_ns": window.end_ns,
            "bridge_dropped_blocks": 0,
            "plugin_dropped_frames": 0
        });
        match window.data {
            WindowData::Signal {
                segment_ids,
                raw,
                filtered,
            } => {
                accepted += 1;
                row["type"] = "signal_window".into();
                row["segment_ids"] = serde_json::json!(segment_ids);
                if let Some(raw) = raw {
                    row["raw"] = serde_json::json!(raw);
                }
                if let Some(filtered) = filtered {
                    row["filtered"] = serde_json::json!(filtered);
                }
            }
            WindowData::Rejected(issues) => {
                rejected += 1;
                row["type"] = "window_rejected".into();
                row["issues"] = serde_json::json!(issues);
            }
        }
        if let Err(error) = serde_json::to_writer(&mut writer, &row)
            .map_err(|error| error.to_string())
            .and_then(|()| writer.write_all(b"\n").map_err(|error| error.to_string()))
        {
            write_error = Some(format!("Записать windows.ndjson: {error}"));
        }
    };
    while let Some(block) = reader.next_block()? {
        let origin = block.started_at;
        let processed = processor.process(block)?;
        builder
            .get_or_insert_with(|| Windows::new_complete(window_input.clone(), origin))
            .push(&processed, 0, &mut save);
    }
    if let Some(builder) = &mut builder {
        builder.finish(&mut save);
    }
    drop(save);
    if let Some(error) = write_error {
        return Err(error);
    }
    writer
        .flush()
        .map_err(|error| format!("Сохранить windows.ndjson: {error}"))?;
    drop(writer);
    let windows_sha256 = hash_file(&path)?;

    let markers_sha256 = if options.markers_required {
        let mut source = storage::EventReader::open(session)?;
        let marker_path = options.output.join("markers.ndjson");
        let mut out =
            BufWriter::new(File::create(&marker_path).map_err(|error| error.to_string())?);
        while let Some(event) = source.next_event()? {
            if is_marker(&event.kind) {
                serde_json::to_writer(&mut out, &event).map_err(|error| error.to_string())?;
                out.write_all(b"\n").map_err(|error| error.to_string())?;
            }
        }
        out.flush().map_err(|error| error.to_string())?;
        drop(out);
        Some(hash_file(&marker_path)?)
    } else {
        None
    };

    let manifest = serde_json::json!({
        "schema_version": 1,
        "run_id": options.run_id,
        "source_sha256": source_sha256,
        "windows_sha256": windows_sha256,
        "markers_sha256": markers_sha256,
        "input": window_input,
        "counts": { "accepted": accepted, "rejected": rejected }
    });
    let manifest_path = options.output.join("manifest.json");
    let mut out = BufWriter::new(File::create(&manifest_path).map_err(|error| error.to_string())?);
    serde_json::to_writer_pretty(&mut out, &manifest).map_err(|error| error.to_string())?;
    out.write_all(b"\n").map_err(|error| error.to_string())?;
    out.flush().map_err(|error| error.to_string())?;
    drop(out);
    let prepared = PreparedWindows {
        directory: options.output.clone(),
        source_sha256,
        windows_sha256,
        manifest_sha256: hash_file(&manifest_path)?,
        markers_sha256,
        accepted,
        rejected,
    };
    verify_unchanged(session, &prepared)?;
    Ok(prepared)
}

fn is_marker(kind: &str) -> bool {
    matches!(
        kind,
        "Marker"
            | "Replay/Marker"
            | "ExperimentStart"
            | "ExperimentEnd"
            | "ExperimentPaused"
            | "ExperimentResumed"
            | "ExperimentCancelled"
            | "ExperimentFailed"
            | "PreparationStart"
            | "PreparationEnd"
            | "TrialStart"
            | "TrialEnd"
            | "BaselineStart"
            | "BaselineEnd"
            | "CueStart"
            | "CueEnd"
            | "TaskStart"
            | "TaskEnd"
            | "RestStart"
            | "RestEnd"
    )
}

pub(crate) fn hash_file(path: &Path) -> Result<String> {
    if !path
        .symlink_metadata()
        .is_ok_and(|metadata| metadata.is_file())
    {
        return Err(format!("Ожидался обычный файл: {}", path.display()));
    }
    let mut input = BufReader::new(
        File::open(path).map_err(|error| format!("Открыть {}: {error}", path.display()))?,
    );
    let mut hash = Sha256::new();
    let mut buffer = [0; 65536];
    loop {
        let size = input
            .read(&mut buffer)
            .map_err(|error| format!("Прочитать {}: {error}", path.display()))?;
        if size == 0 {
            break;
        }
        hash.update(&buffer[..size]);
    }
    Ok(format!("{:x}", hash.finalize()))
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub fn run(options: &plugins::RunOptions, info: plugins::PluginInfo) -> Result<plugins::RunReport> {
    use std::os::unix::fs::DirBuilderExt;

    if info.state != plugins::PluginState::Ready || !info.enabled {
        return Err(info
            .reason
            .unwrap_or_else(|| format!("{}: {}", info.id, info.state)));
    }
    let manifest = info.manifest.ok_or("Манифест недоступен")?;
    let request = manifest
        .capability
        .as_ref()
        .and_then(|capability| capability.session_windows.clone())
        .ok_or("Модуль не объявил session_windows_v1")?;
    let session =
        fs::canonicalize(&options.input).map_err(|error| format!("Открыть запись: {error}"))?;
    let metadata = storage::read_metadata(&session)?;
    let rate = metadata.config.source.sample_rate_hz;
    if request
        .sample_rate_hz
        .is_some_and(|required| (required - rate).abs() > 1e-6)
    {
        return Err(format!(
            "Модулю нужна частота {:?} Гц. Запись содержит {rate} Гц",
            request.sample_rate_hz
        ));
    }
    if options.overwrite {
        return Err("Для session_analysis укажите новый --output без --overwrite".into());
    }
    let name = options.output.file_name().ok_or("Некорректный --output")?;
    let parent = options
        .output
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let parent =
        fs::canonicalize(parent).map_err(|error| format!("Открыть каталог назначения: {error}"))?;
    let output = parent.join(name);
    if output.symlink_metadata().is_ok() {
        return Err(format!("Результат уже существует: {}", output.display()));
    }
    if parent.starts_with(&session) || parent.starts_with(&info.path) {
        return Err("Каталог назначения находится внутри записи или пакета".into());
    }
    let config_file =
        File::open(&options.config).map_err(|error| format!("Открыть конфигурацию: {error}"))?;
    let mut config_bytes = Vec::new();
    config_file
        .take(1_048_577)
        .read_to_end(&mut config_bytes)
        .map_err(|error| error.to_string())?;
    if config_bytes.len() > 1_048_576 {
        return Err("Конфигурация больше 1 МиБ".into());
    }
    let _: serde_json::Value = serde_json::from_slice(&config_bytes)
        .map_err(|error| format!("JSON конфигурации: {error}"))?;
    let config_sha256 = format!("{:x}", Sha256::digest(&config_bytes));
    let run_id = plugins::session::run_id().map_err(|error| error.to_string())?;
    let stage = parent.join(format!(".lemon-session-{run_id}"));
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&stage)
        .map_err(|error| format!("Создать временный каталог: {error}"))?;
    let result_dir = stage.join("result");
    let result: Result<plugins::RunReport> = (|| {
        let prepared = prepare(&PrepareOptions {
            session: session.clone(),
            output: stage.join("input"),
            run_id: run_id.clone(),
            windows: request.window.clone(),
            markers_required: request.markers_required,
        })?;
        let config = stage.join("config.json");
        fs::write(&config, config_bytes).map_err(|error| error.to_string())?;
        fs::create_dir(&result_dir).map_err(|error| error.to_string())?;
        let execution = plugins::session::execute(
            &info.path,
            &manifest,
            &prepared.directory,
            &config,
            &result_dir,
            options.timeout,
        );
        verify_unchanged(&session, &prepared)?;
        if hash_file(&config)? != config_sha256 {
            return Err("Переданная модулю конфигурация изменилась".into());
        }
        execution.map_err(|error| error.to_string())?;
        if !result_dir
            .symlink_metadata()
            .is_ok_and(|metadata| metadata.is_dir())
            || fs::canonicalize(&result_dir).ok().as_ref() != Some(&result_dir)
        {
            return Err("Модуль подменил каталог результата".into());
        }
        let result = plugins::session::validate(&result_dir, &manifest)
            .map_err(|error| error.to_string())?;
        let input = replay_windows::input(
            &metadata.config,
            request.window.clone(),
            &metadata.channel_ids,
        )?;
        let mut provenance = File::create_new(result_dir.join("run-manifest.json"))
            .map_err(|error| format!("Создать run-manifest.json: {error}"))?;
        let mut input = input;
        input.units.fill(metadata.units);
        serde_json::to_writer_pretty(
            &mut provenance,
            &serde_json::json!({
                "schema_version": 1,
                "run_id": run_id,
                "plugin": { "id": manifest.id, "version": manifest.version },
                "config_sha256": config_sha256,
                "model": request.model,
                "source_sha256": prepared.source_sha256,
                "prepared_sha256": {
                    "manifest.json": prepared.manifest_sha256,
                    "windows.ndjson": prepared.windows_sha256,
                    "markers.ndjson": prepared.markers_sha256,
                },
                "input": input,
                "counts": { "accepted": prepared.accepted, "rejected": prepared.rejected },
            }),
        )
        .map_err(|error| error.to_string())?;
        provenance.sync_all().map_err(|error| error.to_string())?;
        plugins::session::publish(&result_dir, &output).map_err(|error| error.to_string())?;
        Ok(plugins::RunReport {
            manifest,
            result,
            output,
        })
    })();
    let result = result.map_err(|error| {
        let log = result_dir.join(".lemon-plugin-stderr.log");
        let tail = log
            .symlink_metadata()
            .ok()
            .filter(|metadata| metadata.is_file())
            .and_then(|_| File::open(log).ok())
            .and_then(|file| {
                let mut text = String::new();
                file.take(4096).read_to_string(&mut text).ok().map(|_| text)
            })
            .unwrap_or_default();
        if tail.trim().is_empty() {
            error
        } else {
            format!("{error}\n{}", tail.trim())
        }
    });
    let _ = fs::remove_dir_all(stage);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_types::{ChannelSamples, Config, Event, RawSignalBlock, Sample};
    use plugins::live::SignalStream;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);

    fn fixture() -> (PathBuf, PathBuf) {
        let root = std::env::temp_dir().join(format!(
            "lemon-session-input-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).expect("fixture root");
        let mut config = Config::default();
        config.processing.window_samples = 8;
        config.processing.hop_samples = 4;
        config.processing.filter_warmup_seconds = 0.02;
        config.processing.reject_low_quality_windows = false;
        let mut writer =
            storage::SessionWriter::create(&root, &storage::Metadata::new(config.clone()))
                .expect("recording");
        for (block_index, first) in [0u64, 10, 25].into_iter().enumerate() {
            let channels = ["A0", "A2"]
                .into_iter()
                .enumerate()
                .map(|(channel, id)| {
                    let samples = (first..first + 10)
                        .map(|i| Sample {
                            sequence: i,
                            timestamp_ns: i * 4_000_000,
                            value: (i as f64 * 0.17).sin() * 4.0 + channel as f64,
                            flags: vec![],
                        })
                        .collect();
                    ChannelSamples {
                        id: id.into(),
                        device: "fixture".into(),
                        samples,
                    }
                })
                .collect();
            writer
                .write_block(&RawSignalBlock {
                    sequence: block_index as u64,
                    started_at: first * 4_000_000,
                    sample_rate_hz: 250.,
                    source: "fixture".into(),
                    synchronized_clock: true,
                    channels,
                    flags: vec![],
                })
                .expect("block");
        }
        writer
            .write_event(&Event {
                timestamp_ns: 0,
                kind: "TrialStart".into(),
                text: "{}".into(),
            })
            .expect("marker");
        writer.flush().expect("flush");
        let session = writer.directory().to_path_buf();
        drop(writer);
        (root, session)
    }

    fn options(
        root: &Path,
        session: &Path,
        name: &str,
        streams: Vec<SignalStream>,
    ) -> PrepareOptions {
        PrepareOptions {
            session: session.into(),
            output: root.join(name),
            run_id: "fixture-run".into(),
            windows: WindowRequest {
                streams,
                channel_ids: vec!["A0".into(), "A2".into()],
            },
            markers_required: false,
        }
    }

    #[test]
    fn prepares_deterministic_streams_and_detects_changes() {
        let (root, session) = fixture();
        for (index, streams) in [
            vec![SignalStream::Raw],
            vec![SignalStream::Filtered],
            vec![SignalStream::Raw, SignalStream::Filtered],
        ]
        .into_iter()
        .enumerate()
        {
            let one = prepare(&options(
                &root,
                &session,
                &format!("one-{index}"),
                streams.clone(),
            ))
            .expect("prepare");
            let two = prepare(&options(
                &root,
                &session,
                &format!("two-{index}"),
                streams.clone(),
            ))
            .expect("repeat");
            assert_eq!(one.windows_sha256, two.windows_sha256);
            assert_eq!((one.accepted, one.rejected), (two.accepted, two.rejected));
            assert!(one.accepted > 0 && one.rejected > 0);
            let bytes = fs::read_to_string(one.directory.join("windows.ndjson")).expect("windows");
            let rows: Vec<serde_json::Value> = bytes
                .lines()
                .map(|line| serde_json::from_str(line).expect("JSON"))
                .collect();
            assert!(rows
                .windows(2)
                .all(|pair| pair[0]["frame_id"].as_u64() < pair[1]["frame_id"].as_u64()));
            assert!(rows
                .iter()
                .any(|row| row["issues"].as_array().is_some_and(|issues| issues
                    .iter()
                    .any(|issue| issue["reason"] == "InsufficientData"))));
            for row in &rows {
                assert_eq!(row["bridge_dropped_blocks"], 0);
                assert_eq!(row["plugin_dropped_frames"], 0);
                if row["type"] == "signal_window" {
                    assert_eq!(
                        row.get("raw").is_some(),
                        streams.contains(&SignalStream::Raw)
                    );
                    assert_eq!(
                        row.get("filtered").is_some(),
                        streams.contains(&SignalStream::Filtered)
                    );
                } else {
                    assert!(row.get("raw").is_none() && row.get("filtered").is_none());
                }
            }
            assert!(!one.directory.join("markers.ndjson").exists());
            verify_unchanged(&session, &one).expect("unchanged");
            fs::write(one.directory.join("windows.ndjson"), "tampered").expect("tamper");
            assert!(verify_unchanged(&session, &one).is_err());
        }
        let mut marked = options(&root, &session, "marked", vec![SignalStream::Raw]);
        marked.markers_required = true;
        let prepared = prepare(&marked).expect("markers");
        assert!(
            fs::read_to_string(prepared.directory.join("markers.ndjson"))
                .expect("read")
                .contains("TrialStart")
        );
        fs::write(prepared.directory.join("markers.ndjson"), "tampered").expect("tamper");
        assert!(verify_unchanged(&session, &prepared).is_err());
        fs::remove_dir_all(root).expect("cleanup");
    }

    #[test]
    fn prepared_windows_match_replay_builder_without_delivery_loss() {
        let (root, session) = fixture();
        let opts = options(
            &root,
            &session,
            "comparison",
            vec![SignalStream::Raw, SignalStream::Filtered],
        );
        let prepared = prepare(&opts).expect("prepare");
        let mut reader = storage::SessionReader::open(&session).expect("reader");
        let metadata = reader.metadata().clone();
        let input = replay_windows::input(
            &metadata.config,
            opts.windows.clone(),
            &metadata.channel_ids,
        )
        .expect("input");
        let mut processor = processing::Processor::new(&metadata.config).expect("processor");
        let mut builder = None;
        let mut frames = Vec::new();
        while let Some(block) = reader.next_block().expect("next") {
            let origin = block.started_at;
            let block = processor.process(block).expect("process");
            builder
                .get_or_insert_with(|| Windows::new(input.clone(), origin))
                .push(&block, 0, &mut |frame| frames.push(frame));
        }
        builder.expect("builder").finish(|frame| frames.push(frame));
        let lines = fs::read_to_string(prepared.directory.join("windows.ndjson")).expect("read");
        let rows: Vec<serde_json::Value> = lines
            .lines()
            .map(|line| serde_json::from_str(line).expect("JSON"))
            .collect();
        assert_eq!(rows.len(), frames.len());
        for (row, frame) in rows.iter().zip(frames) {
            assert_eq!(row["frame_id"], frame.frame);
            assert_eq!(row["start_ns"], frame.start_ns);
            assert_eq!(row["end_ns"], frame.end_ns);
            match frame.data {
                WindowData::Signal {
                    segment_ids,
                    raw,
                    filtered,
                } => {
                    assert_eq!(row["segment_ids"], serde_json::json!(segment_ids));
                    assert_eq!(row["raw"], serde_json::json!(raw));
                    assert_eq!(row["filtered"], serde_json::json!(filtered));
                }
                WindowData::Rejected(issues) => {
                    assert_eq!(row["issues"], serde_json::json!(issues))
                }
            }
        }
        fs::remove_dir_all(root).expect("cleanup");
    }

    #[test]
    fn complete_mode_keeps_empty_candidates_in_a_long_gap() {
        let (root, session) = fixture();
        let metadata = storage::read_metadata(&session).expect("metadata");
        let input = replay_windows::input(
            &metadata.config,
            WindowRequest {
                streams: vec![SignalStream::Raw],
                channel_ids: metadata.channel_ids.clone(),
            },
            &metadata.channel_ids,
        )
        .expect("input");
        let mut windows = Windows::new_complete(input, 0);
        let mut frames = Vec::new();
        let mut reader = storage::SessionReader::open(&session).expect("reader");
        let mut processor = processing::Processor::new(&metadata.config).expect("processor");
        let first = reader.next_block().expect("first").expect("first block");
        windows.push(&processor.process(first).expect("processed"), 0, &mut |f| {
            frames.push(f)
        });
        let mut last = reader.next_block().expect("next").expect("block");
        last.sequence = 1;
        last.started_at = 400 * 4_000_000;
        for channel in &mut last.channels {
            for sample in &mut channel.samples {
                sample.sequence += 390;
                sample.timestamp_ns += 390 * 4_000_000;
            }
        }
        windows.push(&processor.process(last).expect("processed"), 0, &mut |f| {
            frames.push(f)
        });
        windows.finish(|f| frames.push(f));
        assert!(frames.len() > 90);
        assert!(frames
            .windows(2)
            .all(|pair| pair[1].frame == pair[0].frame + 1));
        assert!(frames.iter().any(|frame| matches!(&frame.data, WindowData::Rejected(issues) if issues.iter().any(|issue| issue.reason == plugins::live::WindowReason::MissingSample))));
        fs::remove_dir_all(root).expect("cleanup");
    }

    #[test]
    fn rejects_missing_input_and_preserves_existing_output() {
        let (root, session) = fixture();
        let mut opts = options(&root, &session, "existing", vec![SignalStream::Raw]);
        fs::create_dir(&opts.output).expect("existing");
        fs::write(opts.output.join("keep"), "original").expect("existing data");
        assert!(prepare(&opts).is_err());
        assert_eq!(
            fs::read_to_string(opts.output.join("keep")).expect("existing data"),
            "original"
        );
        opts.output = root.join("missing");
        opts.windows.channel_ids = vec!["missing".into()];
        assert!(prepare(&opts)
            .expect_err("missing channel")
            .contains("missing"));
        assert!(!opts.output.exists());
        fs::remove_dir_all(root).expect("cleanup");
    }
}
