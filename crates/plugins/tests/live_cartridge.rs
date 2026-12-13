#![cfg(any(target_os = "linux", target_os = "macos"))]

use plugins::{
    live::{Discontinuity, Features, LiveRun, Metric, Status},
    Platform,
};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
    thread,
    time::{Duration, Instant},
};

static NEXT: AtomicUsize = AtomicUsize::new(0);
static EXCLUSIVE: std::sync::Mutex<()> = std::sync::Mutex::new(());

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "lemon-live-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).expect("fixture invariant");
        Self(path)
    }

    fn add(&self, platform: &mut Platform, id: &str, mode: &str) -> PathBuf {
        let dir = self.0.join(id);
        fs::create_dir(&dir).expect("fixture invariant");
        let program = dir.join("fixture");
        fs::write(&program, include_str!("fixtures/live_fixture.py")).expect("fixture invariant");
        fs::set_permissions(&program, fs::Permissions::from_mode(0o700))
            .expect("fixture invariant");
        fs::write(
            dir.join("plugin.json"),
            serde_json::json!({
                "schema_version":2, "protocol_version":1,
                "id":id, "display_name":id, "version":"1", "description":"test cartridge",
                "capability":{"kind":"live_panel","inputs":["features"]},
                "entrypoint":{"program":"fixture","args":[mode]},
            })
            .to_string(),
        )
        .expect("fixture invariant");
        platform.add(&dir).expect("fixture invariant");
        dir
    }

    fn platform(&self) -> Platform {
        Platform::open(self.0.join("registry.json")).expect("fixture invariant")
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn wait_for<T>(mut f: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(4);
    loop {
        if let Some(value) = f() {
            return value;
        }
        assert!(Instant::now() < deadline, "timed out waiting for fixture");
        thread::sleep(Duration::from_millis(5));
    }
}

fn ready(platform: &Platform, id: &str) -> LiveRun {
    let run = platform.start_live(id).expect("start");
    wait_for(|| match run.status() {
        Status::Starting => None,
        Status::Ready => Some(()),
        status => panic!("expected ready: {status:?}"),
    });
    run
}

fn submit(run: &LiveRun, frame: u64, drops: u64) {
    run.submit_with_discontinuity(
        Features {
            frame,
            time_ns: frame * 1_000,
            metrics: vec![Metric {
                channel_id: "A0".into(),
                band: "Alpha/Mu".into(),
                low_hz: 8.,
                high_hz: 13.,
                value: 0.42,
            }],
        },
        Discontinuity {
            bridge_dropped_blocks: drops,
            ..Discontinuity::default()
        },
    )
    .expect("submit");
}

#[test]
fn handshake_errors_have_distinct_diagnostics() {
    let _guard = EXCLUSIVE.lock().expect("fixture invariant");
    let fixture = Fixture::new();
    let mut platform = fixture.platform();
    for (mode, expected) in [
        ("reject", "unsupported_protocol_version"),
        ("silent", "timed out"),
        ("partial", "partial NDJSON"),
        ("missing", "reason_code"),
        ("long", "16384"),
        ("control", "unexpected live reply"),
    ] {
        fixture.add(&mut platform, mode, mode);
        let run = if mode == "control" {
            let run = ready(&platform, mode);
            submit(&run, 1, 0);
            run
        } else {
            platform.start_live(mode).expect("fixture invariant")
        };
        let error = wait_for(|| match run.status() {
            Status::Failed(error) => Some(error),
            _ => None,
        });
        assert!(error.contains(expected), "{mode}: {error}");
        assert!(run.stop().is_err());
    }
}

#[test]
fn ordered_panels_recover_and_registry_remains_passive() {
    let _guard = EXCLUSIVE.lock().expect("fixture invariant");
    let fixture = Fixture::new();
    let mut platform = fixture.platform();
    let dir = fixture.add(&mut platform, "order", "order");
    assert_eq!(platform.list().len(), 1);
    assert!(!dir.join("started").exists());
    let run = ready(&platform, "order");
    let id = run.run_id().to_owned();
    submit(&run, 41, 0);
    wait_for(|| run.written_frame().filter(|(frame, _)| *frame == 41));
    submit(&run, 42, 0);
    wait_for(|| (run.unknown_frame() == Some(999)).then_some(()));
    let panel = run.panel().expect("fixture invariant");
    assert_eq!(panel.text, "accepted");
    assert_eq!(panel.time_ns, 42_000);
    submit(&run, 43, 7);
    assert_eq!(
        wait_for(|| run.panel().filter(|p| p.frame == 43)).text,
        "7/0"
    );
    run.stop().expect("fixture invariant");
    assert!(dir.join("stopped").is_file());
    let again = ready(&platform, "order");
    assert_ne!(again.run_id(), id);
    again.stop().expect("fixture invariant");
}

fn running(pid: u32) -> bool {
    #[cfg(target_os = "linux")]
    {
        if let Ok(stat) = fs::read_to_string(format!("/proc/{pid}/stat")) {
            return stat
                .rsplit_once(") ")
                .is_some_and(|(_, fields)| !fields.starts_with('Z'));
        }
    }
    // Signal 0 checks existence without sending a signal.
    unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
}

#[test]
fn nonreading_and_noisy_modules_leave_other_process_responsive_and_stop() {
    let _guard = EXCLUSIVE.lock().expect("fixture invariant");
    let fixture = Fixture::new();
    let mut platform = fixture.platform();
    fixture.add(&mut platform, "good", "good");
    for mode in ["blocked", "noisy"] {
        let dir = fixture.add(&mut platform, mode, mode);
        let bad = ready(&platform, mode);
        let good = ready(&platform, "good");
        assert!(platform.start_live("good").is_err());
        for frame in 1..=64 {
            submit(&bad, frame, 7);
        }
        submit(&good, 1, 7);
        let panel = wait_for(|| good.panel());
        assert_eq!(panel.text, "7/0");
        assert!(bad.dropped_frames() > 0);
        let pid = |file| {
            fs::read_to_string(dir.join(file))
                .expect("fixture invariant")
                .parse()
                .expect("fixture invariant")
        };
        let started = pid("started");
        let descendant = pid("descendant");
        let at = Instant::now();
        bad.stop().expect("fixture invariant");
        assert!(
            at.elapsed() < Duration::from_millis(250),
            "{:?}",
            at.elapsed()
        );
        wait_for(|| (!running(started) && !running(descendant)).then_some(()));
        good.stop().expect("fixture invariant");
    }
}

#[test]
fn final_panel_honors_deadline_and_retains_signal_time() {
    let _guard = EXCLUSIVE.lock().expect("fixture invariant");
    let fixture = Fixture::new();
    let mut platform = fixture.platform();
    for mode in ["good", "late", "no-answer"] {
        fixture.add(&mut platform, mode, mode);
        let run = ready(&platform, mode);
        submit(&run, 1, 0);
        wait_for(|| run.panel());
        submit(&run, 2, 0);
        let eof = Instant::now();
        run.finish_at(eof + Duration::from_millis(750), Some(2));
        wait_for(|| run.written_frame().filter(|(frame, _)| *frame == 2));
        if mode == "good" {
            assert_eq!(wait_for(|| run.final_panel()).time_ns, 2_000);
        } else {
            thread::sleep(
                (eof + Duration::from_millis(750)).saturating_duration_since(Instant::now()),
            );
            assert!(run.final_panel().is_none());
            assert_eq!(run.panel().expect("fixture invariant").time_ns, 1_000);
        }
        run.stop().expect("fixture invariant");
        assert!(
            eof.elapsed() < Duration::from_secs(1),
            "{:?}",
            eof.elapsed()
        );
    }
}

#[test]
fn eof_with_a_full_stdin_pipe_still_reaps_the_process() {
    let _guard = EXCLUSIVE.lock().expect("fixture invariant");
    let fixture = Fixture::new();
    let mut platform = fixture.platform();
    fixture.add(&mut platform, "blocked", "blocked");
    let run = ready(&platform, "blocked");
    let mut blocked = None;
    for frame in 1..=240 {
        run.submit_with_discontinuity(
            Features {
                frame,
                time_ns: frame * 1_000,
                metrics: ['λ', 'φ']
                    .map(|letter| Metric {
                        channel_id: letter.to_string().repeat(64),
                        band: "Alpha/Mu".into(),
                        low_hz: 8.,
                        high_hz: 13.,
                        value: 0.42,
                    })
                    .into(),
            },
            Discontinuity::default(),
        )
        .expect("submit to pipe");
        let probe = Instant::now() + Duration::from_millis(160);
        while Instant::now() < probe && run.written_frame().is_none_or(|(sent, _)| sent != frame) {
            thread::sleep(Duration::from_millis(5));
        }
        if run.written_frame().is_none_or(|(sent, _)| sent != frame) {
            blocked = Some(frame);
            break;
        }
    }
    let final_frame = blocked.expect("fixture filled the stdin pipe");
    let eof = Instant::now();
    let cutoff = eof + Duration::from_millis(750);
    run.finish_at(cutoff, Some(final_frame));
    thread::sleep(cutoff.saturating_duration_since(Instant::now()));
    assert!(run
        .written_frame()
        .is_none_or(|(sent, _)| sent < final_frame));
    assert!(run.final_panel().is_none());
    run.stop().expect("bounded shutdown of blocked stdin");
    assert!(
        eof.elapsed() < Duration::from_secs(1),
        "{:?}",
        eof.elapsed()
    );
}
