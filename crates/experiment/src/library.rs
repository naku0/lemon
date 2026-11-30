//! Discovery and durable session bookkeeping, independent of presentation/runtime.
use super::*;
use core_types::{SessionConfig, SourceConfig};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone)]
pub struct Entry {
    path: PathBuf,
    protocol: Protocol,
    hash: String,
    trials: usize,
    seconds: f64,
}
impl Entry {
    pub fn new(
        path: PathBuf,
        protocol: Protocol,
        hash: String,
        trials: usize,
        seconds: f64,
    ) -> Self {
        Self {
            path,
            protocol,
            hash,
            trials,
            seconds,
        }
    }
    pub fn protocol(&self) -> &Protocol {
        &self.protocol
    }
    pub fn hash(&self) -> &str {
        &self.hash
    }
    pub fn trial_count(&self) -> usize {
        self.trials
    }
    pub fn estimated_seconds(&self) -> f64 {
        self.seconds
    }
}
pub fn discover(directory: &Path) -> Result<(Vec<Entry>, Vec<String>)> {
    let mut entries = Vec::new();
    let mut warnings = Vec::new();
    for file in fs::read_dir(directory).map_err(|e| {
        format!(
            "Каталог протоколов {}: {e}. Выберите другой каталог.",
            directory.display()
        )
    })? {
        let path = file.map_err(|e| e.to_string())?.path();
        if path.extension().is_none_or(|e| e != "json") || !path.is_file() {
            continue;
        }
        match Protocol::load(&path).and_then(|(protocol, hash)| {
            let plan = protocol.resolve()?;
            let seconds = protocol.preparation_seconds
                + plan
                    .iter()
                    .map(|t| t.baseline_seconds + t.cue_seconds + t.task_seconds + t.rest_seconds)
                    .sum::<f64>();
            Ok(Entry {
                path: path.clone(),
                protocol,
                hash,
                trials: plan.len(),
                seconds,
            })
        }) {
            Ok(entry) => entries.push(entry),
            Err(e) => warnings.push(e),
        }
    }
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    Ok((entries, warnings))
}
#[derive(Clone, Default)]
pub struct Queue {
    entries: Vec<Entry>,
}
impl Queue {
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
    pub fn len(&self) -> usize {
        self.entries.len()
    }
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }
    pub fn entry(&self, index: usize) -> Option<&Entry> {
        self.entries.get(index)
    }
    pub fn add(&mut self, entry: Entry) {
        self.entries.push(entry);
    }
    pub fn remove(&mut self, index: usize) -> Option<Entry> {
        (index < self.entries.len()).then(|| self.entries.remove(index))
    }
    pub fn move_item(&mut self, from: usize, to: usize) {
        if from < self.entries.len() && to < self.entries.len() {
            self.entries.swap(from, to);
        }
    }
    pub fn totals(&self) -> (usize, f64) {
        (
            self.entries.iter().map(|e| e.trials).sum(),
            self.entries.iter().map(|e| e.seconds).sum(),
        )
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemStatus {
    NotStarted,
    Completed,
    Aborted,
    Failed,
}

#[derive(Debug, Default)]
pub struct ExecutionOutcome {
    pub recording_path: Option<PathBuf>,
    pub sidecar_path: Option<PathBuf>,
    pub error: Option<String>,
    pub warnings: Vec<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionItem {
    order: usize,
    protocol_id: String,
    name: String,
    relative_path: PathBuf,
    status: ItemStatus,
    completed_trials: usize,
    total_trials: usize,
    warnings: Vec<String>,
}
impl SessionItem {
    pub fn order(&self) -> usize {
        self.order
    }
    pub fn protocol_id(&self) -> &str {
        &self.protocol_id
    }
    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn relative_path(&self) -> &Path {
        &self.relative_path
    }
    pub fn status(&self) -> ItemStatus {
        self.status
    }
    pub fn completed_trials(&self) -> usize {
        self.completed_trials
    }
    pub fn total_trials(&self) -> usize {
        self.total_trials
    }
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }
}
#[derive(Debug, Serialize, Deserialize)]
pub struct Session {
    schema_version: u32,
    id: String,
    name: String,
    started_unix_ms: u128,
    ended_unix_ms: Option<u128>,
    source: SourceConfig,
    montage: SessionConfig,
    experiments: Vec<SessionItem>,
}
impl Session {
    pub fn experiments(&self) -> &[SessionItem] {
        &self.experiments
    }
}
pub fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
}
pub fn validate_name(name: &str) -> Result<()> {
    if name.trim().is_empty()
        || name.len() > 100
        || !name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | ' '))
    {
        return Err(
            "Имя сессии: используйте буквы, цифры, пробелы, дефис или подчёркивание (до 100 байт)."
                .into(),
        );
    }
    Ok(())
}

pub fn planned_session_path(root: &Path, name: &str) -> Result<(PathBuf, bool)> {
    validate_name(name)?;
    for suffix in 0..1000 {
        let path = session_path(root, name, suffix);
        if !path.exists() {
            return Ok((path, suffix > 0));
        }
    }
    Err("Не удалось подобрать свободное имя сессии".into())
}

fn session_path(root: &Path, name: &str, suffix: usize) -> PathBuf {
    root.join(if suffix == 0 {
        name.to_string()
    } else {
        format!("{name}-{suffix}")
    })
}

pub fn verify_output(root: &Path, name: &str) -> Result<(PathBuf, bool)> {
    let planned = planned_session_path(root, name)?;
    fs::create_dir_all(root).map_err(|e| {
        format!(
            "Невозможно создать запись в {}: {e}. Выберите другую папку.",
            root.display()
        )
    })?;
    let probe = root.join(format!(".lemon-write-check-{}", now_ms()));
    File::create(&probe)
        .and_then(|mut file| file.write_all(b"LEMON"))
        .map_err(|e| {
            format!(
                "Невозможно создать запись в {}: {e}. Проверьте права доступа.",
                root.display()
            )
        })?;
    fs::remove_file(&probe).map_err(|e| format!("Проверка папки: {e}"))?;
    Ok(planned)
}
impl Session {
    pub fn create(
        root: &Path,
        name: &str,
        queue: &Queue,
        source: SourceConfig,
        montage: SessionConfig,
    ) -> Result<(Self, PathBuf)> {
        validate_name(name)?;
        if queue.is_empty() {
            return Err("Добавьте хотя бы один эксперимент.".into());
        }
        for entry in queue.entries() {
            entry.protocol.validate()?;
        }
        fs::create_dir_all(root)
            .map_err(|e| format!("Папка недоступна для записи: {e}. Выберите другую папку."))?;
        let mut selected = None;
        for suffix in 0..1000 {
            let path = session_path(root, name, suffix);
            match fs::create_dir(&path) {
                Ok(()) => {
                    selected = Some(path);
                    break;
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => {
                    return Err(format!(
                        "Не удалось создать сессию: {e}. Выберите доступную папку."
                    ))
                }
            }
        }
        let directory = selected.ok_or("Не удалось подобрать свободное имя сессии")?;
        let session = Self {
            schema_version: 1,
            id: format!("session-{}", now_ms()),
            name: name.into(),
            started_unix_ms: now_ms(),
            ended_unix_ms: None,
            source,
            montage,
            experiments: queue
                .entries()
                .iter()
                .enumerate()
                .map(|(i, e)| SessionItem {
                    order: i + 1,
                    protocol_id: e.protocol.id.clone(),
                    name: e.protocol.display_name.clone(),
                    relative_path: PathBuf::from(format!("{:02}-{}", i + 1, e.protocol.id)),
                    status: ItemStatus::NotStarted,
                    completed_trials: 0,
                    total_trials: e.trials,
                    warnings: Vec::new(),
                })
                .collect(),
        };
        session.save(&directory)?;
        Ok((session, directory))
    }
    pub fn save(&self, directory: &Path) -> Result<()> {
        let temp = directory.join("session.json.tmp");
        let mut file = File::create(&temp).map_err(|e| e.to_string())?;
        serde_json::to_writer_pretty(&mut file, self).map_err(|e| e.to_string())?;
        file.write_all(b"\n")
            .and_then(|()| file.sync_all())
            .map_err(|e| e.to_string())?;
        fs::rename(temp, directory.join("session.json")).map_err(|e| e.to_string())
    }

    pub fn finish(&mut self, directory: &Path) -> Result<()> {
        self.ended_unix_ms = Some(now_ms());
        self.save(directory)
    }

    pub fn commit_item(
        &mut self,
        session_directory: &Path,
        index: usize,
        outcome: ExecutionOutcome,
    ) -> Result<()> {
        let item = self
            .experiments
            .get_mut(index)
            .ok_or_else(|| format!("session: item index {index} is out of range"))?;
        item.warnings.extend(outcome.warnings);

        let Some(recording_path) = outcome.recording_path else {
            item.status = if outcome.error.is_some() {
                ItemStatus::Failed
            } else {
                ItemStatus::Aborted
            };
            if let Some(error) = outcome.error {
                item.warnings.push(error);
            }
            return self.save(session_directory);
        };

        let sidecar_path = outcome
            .sidecar_path
            .unwrap_or_else(|| recording_path.join("experiment.json"));
        let sidecar = ExperimentSidecar::read(&sidecar_path).and_then(|sidecar| {
            if sidecar.status == "running" {
                Err("experiment/sidecar: experiment is still marked running".into())
            } else {
                Ok(sidecar)
            }
        });

        match sidecar {
            Ok(sidecar) => {
                item.completed_trials = sidecar
                    .events
                    .iter()
                    .filter(|event| event.kind == "TrialEnd")
                    .count();
                item.status = match sidecar.status.as_str() {
                    "completed" => ItemStatus::Completed,
                    "cancelled" => ItemStatus::Aborted,
                    "failed" => ItemStatus::Failed,
                    _ => unreachable!("validated final sidecar status"),
                };
                if let Some(reason) = sidecar.failure_reason {
                    item.warnings.push(reason);
                }
            }
            Err(error) => {
                item.status = ItemStatus::Failed;
                item.warnings.push(error);
            }
        }
        if let Some(error) = outcome.error {
            item.status = ItemStatus::Failed;
            if !item.warnings.iter().any(|warning| warning == &error) {
                item.warnings.push(error);
            }
        }

        let final_path = session_directory.join(&item.relative_path);
        if recording_path != final_path {
            match fs::rename(&recording_path, &final_path) {
                Ok(()) => {}
                Err(error) => {
                    item.relative_path = recording_path
                        .strip_prefix(session_directory)
                        .map(PathBuf::from)
                        .unwrap_or(recording_path);
                    item.warnings
                        .push(format!("Запись сохранена под исходным именем: {error}"));
                }
            }
        }
        self.save(session_directory)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn names_never_escape_root() {
        for s in ["", "..", "../recording", "/tmp", "a/b", "a\\b"] {
            assert!(validate_name(s).is_err());
        }
        assert!(validate_name("Сессия-1").is_ok());
    }
    #[test]
    fn session_creation_collision_and_atomic_roundtrip() {
        let root = std::env::temp_dir().join(format!(
            "lemon-library-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        let (entries, _) =
            discover(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../experiments"))
                .expect("library");
        let q = Queue {
            entries: vec![entries[0].clone(), entries[1].clone()],
        };
        let (mut session, first) = Session::create(
            &root,
            "test",
            &q,
            SourceConfig::default(),
            SessionConfig::default(),
        )
        .expect("first session");
        let (_, second) = Session::create(
            &root,
            "test",
            &q,
            SourceConfig::default(),
            SessionConfig::default(),
        )
        .expect("collision handled");
        assert_ne!(first, second);
        session.experiments[0].status = ItemStatus::Completed;
        session.experiments[1].status = ItemStatus::Aborted;
        session.ended_unix_ms = Some(now_ms());
        session.save(&first).expect("atomic update");
        let read: Session =
            serde_json::from_slice(&fs::read(first.join("session.json")).expect("saved file"))
                .expect("roundtrip");
        assert!(matches!(read.experiments[0].status, ItemStatus::Completed));
        assert!(matches!(read.experiments[1].status, ItemStatus::Aborted));
        assert!(read
            .experiments
            .iter()
            .all(|e| e.relative_path.components().count() == 1));
        assert!(!first.join("session.json.tmp").exists());
        fs::remove_dir_all(root).expect("remove test-owned directory");
    }

    #[test]
    fn output_preview_reports_name_conflict() {
        let root = std::env::temp_dir().join(format!("lemon-output-test-{}", now_ms()));
        fs::create_dir_all(root.join("session")).expect("occupied name");
        let (path, conflict) = verify_output(&root, "session").expect("writable root");
        assert!(conflict);
        assert_ne!(path, root.join("session"));
        fs::remove_dir_all(root).expect("remove test directory");
    }

    #[test]
    fn corrupt_sidecar_marks_item_failed_and_preserves_raw_recording() {
        let root = std::env::temp_dir().join(format!("lemon-commit-test-{}", now_ms()));
        let (entries, _) =
            discover(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../experiments"))
                .expect("library");
        let queue = Queue {
            entries: vec![entries[0].clone(), entries[1].clone()],
        };
        let (mut session, directory) = Session::create(
            &root,
            "commit",
            &queue,
            SourceConfig::default(),
            SessionConfig::default(),
        )
        .expect("session");
        let recording = directory.join("temporary-recording");
        fs::create_dir(&recording).expect("recording directory");
        fs::write(recording.join("raw.csv"), b"timestamp_ns,A0\n0,1\n").expect("raw");
        fs::write(recording.join("experiment.json"), b"{broken").expect("bad sidecar");

        session
            .commit_item(
                &directory,
                0,
                ExecutionOutcome {
                    recording_path: Some(recording),
                    sidecar_path: None,
                    error: None,
                    warnings: Vec::new(),
                },
            )
            .expect("commit failed item");

        let item = &session.experiments[0];
        assert_eq!(item.status, ItemStatus::Failed);
        assert!(item
            .warnings
            .iter()
            .any(|warning| warning.contains("invalid JSON")));
        assert!(directory
            .join(&item.relative_path)
            .join("raw.csv")
            .is_file());
        assert_eq!(session.experiments[1].status, ItemStatus::NotStarted);
        let persisted: Session = serde_json::from_slice(
            &fs::read(directory.join("session.json")).expect("session manifest"),
        )
        .expect("valid session manifest");
        assert_eq!(persisted.experiments[0].status, ItemStatus::Failed);
        assert_eq!(persisted.experiments[1].status, ItemStatus::NotStarted);
        fs::remove_dir_all(root).expect("remove test directory");
    }
    #[test]
    fn bundled_protocols_and_queue() {
        let (entries, warnings) =
            discover(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../experiments"))
                .expect("bundled library");
        assert!(warnings.is_empty(), "{warnings:?}");
        assert!(entries.len() >= 6);
        let mut q = Queue { entries };
        let first = q.entries[0].protocol.id.clone();
        q.move_item(0, 1);
        assert_eq!(q.entries[1].protocol.id, first);
        assert!(q.totals().0 >= 90);
        for e in q.entries {
            assert!(e
                .protocol
                .resolve()
                .expect("valid trial plan")
                .iter()
                .all(|t| t.label.contains("Не выполняйте")));
        }
    }
}
