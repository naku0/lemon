use super::*;
use crate::{resolve_program, Platform, PluginState};
use std::{
    collections::VecDeque,
    io::{self, Read, Write},
    os::{fd::AsRawFd, unix::process::CommandExt},
    process::{Child, Command, Stdio},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Mutex,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const LINE: usize = 16 * 1024;
const TAIL: usize = LINE;
const QUEUE: usize = 1;
const HISTORY: usize = 64;
const TICK: Duration = Duration::from_millis(5);
const HANDSHAKE: Duration = Duration::from_secs(2);
const WRITE_TIMEOUT: Duration = Duration::from_secs(1);
const GRACE: Duration = Duration::from_millis(100);
const REAP: Duration = Duration::from_millis(140);
static ACTIVE: AtomicUsize = AtomicUsize::new(0);
const MAX_INTEGER: u64 = (1 << 53) - 1;
const UPDATE_PERIOD: Duration = Duration::from_millis(100);

struct Slot;
impl Slot {
    fn acquire() -> Result<Self> {
        ACTIVE
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                (n < 2).then_some(n + 1)
            })
            .map(|_| Self)
            .map_err(|_| PlatformError::Execution("too many live cartridges (limit: 2)".into()))
    }
}
impl Drop for Slot {
    fn drop(&mut self) {
        ACTIVE.fetch_sub(1, Ordering::AcqRel);
    }
}

fn new_run_id() -> io::Result<String> {
    let mut bytes = [0; 16];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    bytes[6] = (bytes[6] & 15) | 64;
    bytes[8] = (bytes[8] & 63) | 128;
    let mut id = String::with_capacity(36);
    for (index, byte) in bytes.iter().enumerate() {
        use std::fmt::Write as _;
        if matches!(index, 4 | 6 | 8 | 10) {
            id.push('-');
        }
        write!(&mut id, "{byte:02x}").expect("write to string");
    }
    Ok(id)
}

fn valid_id(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    Starting,
    Ready,
    Stopped,
    Failed(String),
}

struct State {
    status: Status,
    queue: VecDeque<(Features, u64)>,
    written: Option<(u64, Instant)>,
    cutoff: Option<(Instant, Option<u64>)>,
    final_panel: Option<Panel>,
    latest_panel: Option<Panel>,
    unknown_frame: Option<u64>,
    dropped: u64,
    last: Option<(u64, u64)>,
    panel: Option<Panel>,
    stderr: VecDeque<u8>,
}

pub struct LiveRun {
    id: String,
    state: Arc<Mutex<State>>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Platform {
    /// Start a registered, enabled live panel. Poll status for the handshake result.
    pub fn start_live(&self, id: &str) -> Result<LiveRun> {
        let entry = self
            .registry
            .plugins
            .iter()
            .find(|entry| entry.id == id)
            .ok_or_else(|| PlatformError::Registry(format!("unknown plugin ID {id:?}")))?;
        let info = crate::check_entry(entry);
        if info.state != PluginState::Ready {
            return Err(PlatformError::Execution(
                info.reason
                    .unwrap_or_else(|| format!("{id}: {}", info.state)),
            ));
        }
        let manifest = info.manifest.expect("ready plugin has a manifest");
        if manifest.capability.is_none() {
            return Err(PlatformError::Execution(
                "plugin does not provide live_panel".into(),
            ));
        }
        let program = resolve_program(&info.path, &manifest.entrypoint.program)?;
        let slot = Slot::acquire()?;
        let run_id = new_run_id().map_err(|error| PlatformError::Execution(error.to_string()))?;
        let hello = line(&serde_json::json!({
            "type":"hello", "run_id":run_id, "version":PROTOCOL_VERSION, "context":"replay"
        }))
        .map_err(PlatformError::Execution)?;
        let worker_id = run_id.clone();
        let state = Arc::new(Mutex::new(State {
            status: Status::Starting,
            queue: VecDeque::new(),
            dropped: 0,
            written: None,
            cutoff: None,
            final_panel: None,
            latest_panel: None,
            unknown_frame: None,
            last: None,
            panel: None,
            stderr: VecDeque::new(),
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let shared = Arc::clone(&state);
        let stopping = Arc::clone(&stop);
        let mut command = Command::new(program);
        command
            .args(manifest.entrypoint.args)
            .current_dir(info.path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0);
        let worker = thread::Builder::new()
            .name(format!("live-plugin-{id}"))
            .spawn(move || {
                let _slot = slot;
                let result = match command.spawn() {
                    Ok(mut child) => {
                        let result = exchange(&mut child, &worker_id, &shared, &stopping, hello);
                        let cleanup = reap(&mut child);
                        match (result, cleanup) {
                            (Err(error), Err(cleanup)) => Err(format!("{error}; {cleanup}")),
                            (result, cleanup) => result.and(cleanup),
                        }
                    }
                    Err(error) => Err(format!("could not start plugin: {error}")),
                };
                shared.lock().expect("live process invariant").status = match result {
                    Ok(()) => Status::Stopped,
                    Err(error) => Status::Failed(error),
                };
            })
            .map_err(|e| PlatformError::Execution(e.to_string()))?;
        Ok(LiveRun {
            id: run_id,
            state,
            stop,
            worker: Some(worker),
        })
    }
}

impl LiveRun {
    pub fn run_id(&self) -> &str {
        &self.id
    }
    pub fn status(&self) -> Status {
        self.state
            .lock()
            .expect("live process invariant")
            .status
            .clone()
    }
    pub fn panel(&self) -> Option<Panel> {
        self.state
            .lock()
            .expect("live process invariant")
            .panel
            .clone()
    }
    pub fn dropped_frames(&self) -> u64 {
        self.state.lock().expect("live process invariant").dropped
    }
    pub fn stderr_tail(&self) -> Vec<u8> {
        self.state
            .lock()
            .expect("live process invariant")
            .stderr
            .iter()
            .copied()
            .collect()
    }

    pub fn written_frame(&self) -> Option<(u64, Instant)> {
        self.state.lock().expect("live state").written
    }

    pub fn unknown_frame(&self) -> Option<u64> {
        self.state.lock().expect("live state").unknown_frame
    }

    pub fn finish_at(&self, cutoff: Instant, frame: Option<u64>) {
        let mut state = self.state.lock().expect("live state");
        state.cutoff = Some((cutoff, frame));
        state.final_panel = state
            .latest_panel
            .as_ref()
            .filter(|panel| Some(panel.frame) == frame && panel.received_at <= cutoff)
            .cloned();
    }
    pub fn latest_panel(&self) -> Option<Panel> {
        self.state.lock().expect("live state").latest_panel.clone()
    }

    pub fn final_panel(&self) -> Option<Panel> {
        self.state.lock().expect("live state").final_panel.clone()
    }

    pub fn submit_with_discontinuity(&self, frame: Features, gaps: Discontinuity) -> Result<()> {
        let invalid = frame.frame > MAX_INTEGER
            || frame.time_ns > MAX_INTEGER
            || gaps.bridge_dropped_blocks > MAX_INTEGER
            || !(1..=2).contains(&frame.metrics.len())
            || frame.metrics.iter().any(|metric| {
                metric.channel_id.is_empty()
                    || !valid_text(&metric.channel_id, 64)
                    || !matches!(metric.band.as_str(), "Mu" | "Alpha/Mu")
                    || !metric.low_hz.is_finite()
                    || !metric.high_hz.is_finite()
                    || metric.low_hz < 0.
                    || metric.low_hz >= metric.high_hz
                    || !(0. ..=1.).contains(&metric.value)
            })
            || (frame.metrics.len() == 2
                && frame.metrics[0].channel_id == frame.metrics[1].channel_id);
        if invalid {
            return Err(PlatformError::Execution(
                "invalid live feature metrics".into(),
            ));
        }
        let mut state = self.state.lock().expect("live process invariant");
        if state.status != Status::Ready || self.stop.load(Ordering::Acquire) {
            return Err(PlatformError::Execution("live panel is not ready".into()));
        }
        if state
            .last
            .is_some_and(|(n, time)| frame.frame <= n || frame.time_ns < time)
        {
            return Err(PlatformError::Execution(
                "live frame number or signal time went backwards".into(),
            ));
        }
        state.last = Some((frame.frame, frame.time_ns));
        if state.queue.len() == QUEUE {
            state.queue.pop_front();
            state.dropped += 1;
        }
        state.queue.push_back((frame, gaps.bridge_dropped_blocks));
        Ok(())
    }

    /// Request shutdown without waiting. Suitable for a UI command.
    pub fn request_stop(&self) {
        self.stop.store(true, Ordering::Release);
    }

    /// Wait for shutdown from an app worker. Returns the failure of this run, if any.
    pub fn stop(mut self) -> Result<()> {
        self.request_stop();
        self.worker
            .take()
            .expect("live process invariant")
            .join()
            .map_err(|_| PlatformError::Execution("live worker panicked".into()))?;
        match self.status() {
            Status::Failed(error) => Err(PlatformError::Execution(error)),
            _ => Ok(()),
        }
    }
}

impl Drop for LiveRun {
    fn drop(&mut self) {
        self.request_stop();
    }
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum Reply {
    Ready {
        run_id: String,
        accepted: bool,
        version: serde_json::Value,
        reason_code: serde_json::Value,
    },
    Panel {
        run_id: String,
        source_frame_id: u64,
        text: String,
    },
}

fn line(message: &impl Serialize) -> std::result::Result<Vec<u8>, String> {
    let mut bytes = serde_json::to_vec(message).map_err(|error| error.to_string())?;
    if bytes.len() >= LINE {
        return Err("NDJSON line exceeds 16384 bytes".into());
    }
    bytes.push(b'\n');
    Ok(bytes)
}

fn nonblocking(pipe: &impl AsRawFd) -> io::Result<()> {
    let fd = pipe.as_raw_fd();
    // Both calls apply to an owned parent-side pipe descriptor.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags == -1 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

struct WriteLine {
    bytes: Vec<u8>,
    offset: usize,
    frame: Option<(u64, u64)>,
    deadline: Instant,
}

impl WriteLine {
    fn new(bytes: Vec<u8>, frame: Option<(u64, u64)>) -> Self {
        Self {
            bytes,
            offset: 0,
            frame,
            deadline: Instant::now() + WRITE_TIMEOUT,
        }
    }
}

fn exchange(
    child: &mut Child,
    id: &str,
    state: &Mutex<State>,
    stop: &AtomicBool,
    hello: Vec<u8>,
) -> std::result::Result<(), String> {
    let mut stdin = child.stdin.take().expect("live process invariant");
    let mut stdout = child.stdout.take().expect("live process invariant");
    let mut stderr = child.stderr.take().expect("live process invariant");
    nonblocking(&stdin)
        .and_then(|()| nonblocking(&stdout))
        .and_then(|()| nonblocking(&stderr))
        .map_err(|e| format!("configure live pipes: {e}"))?;
    let handshake = Instant::now() + HANDSHAKE;
    let mut stopping = None;
    let mut sent_stop = false;
    let mut hello_sent = false;
    let mut ready = false;
    let mut pending = Some(WriteLine::new(hello, None));
    let mut frames = VecDeque::with_capacity(HISTORY);
    let mut incoming = Vec::new();
    let mut last_write = None;
    let mut last_publish = None;
    let mut buffer = [0; 8192];
    let mut exited = None;
    loop {
        let now = Instant::now();
        if exited.is_none() {
            exited = observe_exit(child)?.map(|(clean, code)| (now, clean, code));
        }
        let cutoff = state.lock().expect("live state").cutoff.map(|(at, _)| at);
        if stopping.is_none()
            && (stop.load(Ordering::Acquire) || cutoff.is_some_and(|at| now >= at))
        {
            stopping = Some(cutoff.map_or(now, |at| at.min(now)) + GRACE);
            if pending
                .as_ref()
                .is_some_and(|item| item.frame.is_some() && item.offset == 0)
            {
                pending = None;
            }
        }
        if stopping.is_some_and(|end| now >= end) {
            return Ok(());
        }
        if stopping.is_none() && !ready && now >= handshake {
            return Err("live handshake timed out".into());
        }
        // Bound each pass so a flooded pipe cannot starve the other pipes or shutdown.
        if let Some(size) = read(&mut stderr, &mut buffer)? {
            let mut state = state.lock().expect("live process invariant");
            let excess = (state.stderr.len() + size).saturating_sub(TAIL);
            let discard = excess.min(state.stderr.len());
            state.stderr.drain(..discard);
            state.stderr.extend(&buffer[..size]);
        }
        if pending.is_none() {
            if stopping.is_some() && !sent_stop {
                pending = Some(WriteLine::new(
                    line(&serde_json::json!({"type":"stop", "run_id":id}))?,
                    None,
                ));
                sent_stop = true;
            } else if ready
                && stopping.is_none()
                && last_write.is_none_or(|at| now >= at + UPDATE_PERIOD)
            {
                let mut shared = state.lock().expect("live state");
                if let Some((frame, drops)) = shared.queue.pop_front() {
                    let metrics: Vec<_> = frame.metrics.iter().map(|m| serde_json::json!({
                        "channel_id": m.channel_id, "band": m.band,
                        "low_hz": m.low_hz, "high_hz": m.high_hz, "value": m.value, "unit":"ratio"
                    })).collect();
                    pending = Some(WriteLine::new(
                        line(&serde_json::json!({
                            "type":"features", "run_id":id, "frame_id":frame.frame,
                            "signal_time_ns":frame.time_ns, "metrics":metrics,
                            "bridge_dropped_blocks":drops, "plugin_dropped_frames":shared.dropped,
                        }))?,
                        Some((frame.frame, frame.time_ns)),
                    ));
                }
            }
        }
        if let Some(item) = pending.as_mut().filter(|_| exited.is_none()) {
            match stdin.write(&item.bytes[item.offset..]) {
                Ok(size) => item.offset += size,
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                    ) => {}
                Err(_) if stopping.is_some() => return Ok(()),
                Err(e) => return Err(format!("write live stdin: {e}")),
            }
            if item.offset == item.bytes.len() {
                if let Some(frame) = item.frame {
                    if frames.len() == HISTORY {
                        frames.pop_front();
                    }
                    frames.push_back(frame);
                    let at = Instant::now();
                    last_write = Some(at);
                    state.lock().expect("live state").written = Some((frame.0, at));
                } else {
                    hello_sent = true;
                }
                pending = None;
            } else if stopping.is_none() && cutoff.is_none() && now >= item.deadline {
                return Err("live stdin write timed out".into());
            }
        }
        let output = read(&mut stdout, &mut buffer)?;
        match output {
            Some(0) if !incoming.is_empty() => return Err("partial NDJSON at EOF".into()),
            Some(0) if stopping.is_none() && exited.is_none() => {
                return Err("live plugin stdout closed".into())
            }
            Some(0) => {}
            Some(size) => {
                for &byte in &buffer[..size] {
                    if byte == b'\n' {
                        let reply = std::str::from_utf8(&incoming)
                            .map_err(|_| "invalid UTF-8 in live reply")?;
                        let reply = serde_json::from_str(reply)
                            .map_err(|e| format!("invalid live reply: {e}"))?;
                        incoming.clear();
                        match reply {
                            Reply::Ready {
                                run_id,
                                accepted,
                                version,
                                reason_code,
                            } if !ready && hello_sent && run_id == id => {
                                if !accepted
                                    && version.is_null()
                                    && reason_code.as_str() == Some("unsupported_protocol_version")
                                {
                                    return Err(
                                        "live handshake refused: unsupported_protocol_version"
                                            .into(),
                                    );
                                }
                                if !accepted
                                    || version.as_u64() != Some(u64::from(PROTOCOL_VERSION))
                                    || !reason_code.is_null()
                                {
                                    return Err("invalid ready fields".into());
                                }
                                ready = true;
                                if stopping.is_none() {
                                    state.lock().expect("live state").status = Status::Ready;
                                }
                            }
                            Reply::Panel {
                                run_id,
                                source_frame_id: frame,
                                text,
                            } if ready
                                && valid_id(&run_id)
                                && frame <= MAX_INTEGER
                                && valid_text(&text, 160) =>
                            {
                                if run_id != id || stopping.is_some() {
                                    continue;
                                }
                                let mut shared = state.lock().expect("live state");
                                let Some(&(_, time_ns)) =
                                    frames.iter().find(|sent| sent.0 == frame)
                                else {
                                    shared.unknown_frame = Some(frame);
                                    continue;
                                };
                                let received_at = Instant::now();
                                if shared
                                    .cutoff
                                    .is_some_and(|(cutoff, _)| received_at > cutoff)
                                    || shared
                                        .latest_panel
                                        .as_ref()
                                        .is_some_and(|panel| panel.frame >= frame)
                                {
                                    continue;
                                }
                                let panel = Panel {
                                    frame,
                                    time_ns,
                                    text,
                                    received_at,
                                };
                                if shared
                                    .cutoff
                                    .is_some_and(|(_, final_frame)| Some(frame) == final_frame)
                                {
                                    shared.final_panel = Some(panel.clone());
                                }
                                shared.latest_panel = Some(panel.clone());
                                if last_publish.is_none_or(|at| at + UPDATE_PERIOD <= received_at) {
                                    last_publish = Some(received_at);
                                    shared.panel = Some(panel);
                                }
                            }
                            _ => {
                                return Err(
                                    "unexpected live reply, invalid fields or unknown run_id/frame"
                                        .into(),
                                )
                            }
                        }
                    } else {
                        if incoming.len() >= LINE - 1 {
                            return Err("NDJSON line exceeds 16384 bytes".into());
                        }
                        incoming.push(byte);
                    }
                }
            }
            None => {}
        }
        if let Some((exit_at, clean, code)) = exited {
            if matches!(output, None | Some(0)) || now.duration_since(exit_at) >= GRACE {
                if !incoming.is_empty() {
                    return Err("partial NDJSON at process exit".into());
                }
                return if stopping.is_some() && clean {
                    Ok(())
                } else {
                    Err(format!("live plugin exited (status {code})"))
                };
            }
        }
        thread::sleep(TICK);
    }
}

fn observe_exit(child: &Child) -> std::result::Result<Option<(bool, i32)>, String> {
    // Keep the leader unreaped so its PID cannot be reused before the group is signaled.
    let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
    let result = unsafe {
        libc::waitid(
            libc::P_PID,
            child.id(),
            &mut info,
            libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
        )
    };
    if result == -1 {
        let error = io::Error::last_os_error();
        return if error.kind() == io::ErrorKind::Interrupted {
            Ok(None)
        } else {
            Err(format!("observe live plugin exit: {error}"))
        };
    }
    if unsafe { info.si_pid() } == 0 {
        return Ok(None);
    }
    let code = unsafe { info.si_status() };
    Ok(Some((info.si_code == libc::CLD_EXITED && code == 0, code)))
}

fn read(pipe: &mut impl Read, buffer: &mut [u8]) -> std::result::Result<Option<usize>, String> {
    match pipe.read(buffer) {
        Ok(size) => Ok(Some(size)),
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
            ) =>
        {
            Ok(None)
        }
        Err(e) => Err(format!("read live pipe: {e}")),
    }
}

fn reap(child: &mut Child) -> std::result::Result<(), String> {
    // process_group(0) makes the child's PID the group ID, including ordinary descendants.
    let result = unsafe { libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL) };
    if result == -1 {
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(libc::ESRCH) {
            let _ = child.kill();
        }
    }
    let end = Instant::now() + REAP;
    while Instant::now() < end {
        if child
            .try_wait()
            .map_err(|e| format!("reap live plugin: {e}"))?
            .is_some()
        {
            return Ok(());
        }
        thread::sleep(TICK);
    }
    Err("live process did not exit after SIGKILL".into())
}
