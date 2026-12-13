use app::Runtime;
use core_types::{Config, Result};
use std::path::PathBuf;

pub fn start_runtime(
    config: &Config,
    source: Box<dyn source::SignalSource>,
    record: bool,
    dashboard: bool,
    registry: PathBuf,
) -> Result<(Runtime, Option<Cartridge>)> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if dashboard && config.source.mode == "replay" {
        return unix::start(config, source, record, registry);
    }
    let _ = (dashboard, registry);
    Runtime::start(config.clone(), source, record).map(|runtime| (runtime, None))
}

pub struct Cartridge {
    pub ui: Option<tui::ReplayPanelUi>,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    worker: Option<std::thread::JoinHandle<()>>,
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
impl Drop for Cartridge {
    fn drop(&mut self) {
        self.ui.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[path = "replay_windows.rs"]
mod replay_windows;

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod unix {
    use super::replay_windows::{self, Windows};
    use super::*;
    use core_types::{Broadcast, ProcessedSignalBlock, Subscription};
    use plugins::live::{
        Discontinuity, Features, LiveRun, Metric, Status, WindowFrame, WINDOW_PROTOCOL_VERSION,
    };
    use std::{
        sync::{
            mpsc::{self, TryRecvError},
            Arc, Mutex,
        },
        thread,
        time::{Duration, Instant},
    };
    use tui::{ReplayPanelSnapshot, ReplayPanelState as Stage, ReplayPanelUi};

    const MODULE_ID: &str = "mu-replay";
    const BUS_CAPACITY: usize = 8;
    const EOF_EXCHANGE_BUDGET: Duration = Duration::from_millis(750);
    const POLL: Duration = Duration::from_millis(5);

    pub(super) fn start(
        config: &Config,
        source: Box<dyn source::SignalSource>,
        record: bool,
        registry: PathBuf,
    ) -> Result<(Runtime, Option<Cartridge>)> {
        let mut bus = Broadcast::default();
        let input = bus.subscribe(BUS_CAPACITY);
        let runtime = Runtime::start_with_bus(config.clone(), source, record, bus)?;
        let status = runtime.status.clone();
        let mut bridge = Bridge::new(config);
        let config = config.clone();
        let (toggle, requests) = mpsc::sync_channel(2);
        let shared = Arc::new(Mutex::new(ReplayPanelSnapshot::default()));
        let output = shared.clone();
        let worker = thread::spawn(move || {
            let mut active = None;
            let mut windows = None;
            let mut want_windows = false;
            let mut tail_sent = false;
            let mut wanted = false;
            let mut waiting = None;
            let mut final_frame = None;
            let mut current = ReplayPanelSnapshot::default();
            loop {
                let (eof, finished, lost, failure) = {
                    let status = status.lock().unwrap_or_else(|p| p.into_inner());
                    (
                        status.source_eof,
                        status.finished,
                        status.lost_samples,
                        status.fatal_error.clone(),
                    )
                };
                let deadline = eof.map(|at| at + EOF_EXCHANGE_BUDGET);
                match requests.try_recv() {
                    Err(TryRecvError::Disconnected) => break,
                    Ok(mode) if wanted => {
                        wanted = false;
                        if let Some(run) = active.take() {
                            stop(run);
                        }
                        waiting = None;
                        windows = None;
                        current.panel = None;
                        current.unknown_frame = None;
                        current.gaps.plugin_dropped_frames = 0;
                        current.state = if eof.is_some() {
                            Stage::Finished(None)
                        } else {
                            Stage::Stopped
                        };
                        if eof.is_none() && !finished && want_windows != mode {
                            want_windows = mode;
                            current.windows = mode;
                            tail_sent = false;
                            final_frame = None;
                            wanted = true;
                            current.state = Stage::Waiting;
                        }
                    }
                    Ok(mode) if !finished && eof.is_none() => {
                        want_windows = mode;
                        current.windows = mode;
                        tail_sent = false;
                        wanted = true;
                        waiting = None;
                        final_frame = None;
                        current.panel = None;
                        current.unknown_frame = None;
                        current.gaps.plugin_dropped_frames = 0;
                        current.state = Stage::Waiting;
                    }
                    _ => {}
                }
                if wanted
                    && active.is_none()
                    && !bridge.channels.is_empty()
                    && deadline.is_none_or(|end| Instant::now() < end)
                {
                    let started = if want_windows {
                        bridge
                            .start_windows(&registry, &config)
                            .map(|(run, builder)| {
                                windows = Some(builder);
                                run
                            })
                    } else {
                        bridge.start(&registry)
                    };
                    match started {
                        Ok(run) => active = Some(run),
                        Err(error) => {
                            wanted = false;
                            current.state = Stage::Failed(error);
                        }
                    }
                }
                if let Some(run) = &active {
                    if let Some(panel) = run.panel() {
                        let cutoff = deadline;
                        if cutoff.is_none_or(|end| panel.received_at <= end) {
                            current.panel = Some(panel);
                        }
                    }
                    current.gaps.plugin_dropped_frames = run.dropped_frames();
                    current.unknown_frame = run.unknown_frame();
                    match run.status() {
                        Status::Ready => {
                            current.state = if current.panel.is_some() {
                                Stage::Running
                            } else {
                                Stage::Waiting
                            };
                            submit_pending(run, &mut waiting, &mut current, &mut wanted);
                        }
                        Status::Failed(error) => {
                            current.state = if eof.is_some()
                                && final_frame.is_some()
                                && error == "live stdin write timed out"
                            {
                                Stage::Finished(Some("Финальный кадр не доставлен".into()))
                            } else {
                                Stage::Failed(error)
                            };
                            wanted = false;
                        }
                        _ => {}
                    }
                }
                let accept_power = wanted && eof.is_none();
                let mut queue = |delivery: Frame, dropped| {
                    final_frame = Some(match &delivery {
                        Frame::Power(frame) => frame.frame,
                        Frame::Window(frame) => frame.frame,
                    });
                    waiting = Some((
                        delivery,
                        Discontinuity {
                            source_lost_samples: lost,
                            bridge_dropped_blocks: dropped,
                            plugin_dropped_frames: 0,
                        },
                    ));
                    if let Some(run) = &active {
                        submit_pending(run, &mut waiting, &mut current, &mut wanted);
                    }
                };
                let drained = drain(&input, deadline, |block, dropped| {
                    let power = bridge.convert(block, dropped, lost);
                    if let Some(builder) = &mut windows {
                        builder.push(block, dropped, &mut |frame| {
                            queue(Frame::Window(frame), dropped)
                        });
                    } else if let Some((frame, _)) = power.filter(|_| accept_power) {
                        queue(Frame::Power(frame), dropped);
                    }
                });
                if let Some(builder) = &mut windows {
                    if eof.is_some() && drained && !tail_sent {
                        builder.finish(|frame| queue(Frame::Window(frame), input.dropped_count()));
                        tail_sent = true;
                    }
                }
                current.gaps.source_lost_samples = lost;
                current.gaps.bridge_dropped_blocks = input.dropped_count();
                if !wanted {
                    windows = None;
                    if let Some(run) = active.take() {
                        stop(run);
                    }
                }
                if let Some(eof) = eof.filter(|_| {
                    (!want_windows
                        || tail_sent
                        || deadline.is_some_and(|end| Instant::now() >= end))
                        && !matches!(current.state, Stage::Finished(_) | Stage::Failed(_))
                }) {
                    if let Some(run) = &active {
                        run.finish_at(eof + EOF_EXCHANGE_BUDGET, final_frame);
                        if let Some(panel) = run.final_panel().or_else(|| {
                            run.latest_panel()
                                .filter(|panel| panel.received_at <= eof + EOF_EXCHANGE_BUDGET)
                        }) {
                            current.panel = Some(panel);
                        }
                    }
                    let decision = finish_decision(
                        eof,
                        Instant::now(),
                        final_frame.filter(|_| wanted),
                        active.as_ref().and_then(LiveRun::written_frame),
                        current
                            .panel
                            .as_ref()
                            .map(|panel| (panel.frame, panel.received_at)),
                    );
                    if let Some(detail) = decision {
                        if let Some(run) = active.take() {
                            stop(run);
                        }
                        wanted = false;
                        waiting = None;
                        current.state = Stage::Finished(detail.map(str::to_owned));
                    }
                } else if finished && eof.is_none() {
                    if let Some(run) = active.take() {
                        stop(run);
                    }
                    wanted = false;
                    waiting = None;
                    if !matches!(current.state, Stage::Failed(_) | Stage::Stopped) {
                        current.state = failure.map_or(Stage::Stopped, Stage::Failed);
                    }
                }
                *output.lock().unwrap_or_else(|p| p.into_inner()) = current.clone();
                thread::sleep(POLL);
            }
            if let Some(run) = active {
                stop(run);
            }
        });
        Ok((
            runtime,
            Some(Cartridge {
                ui: Some(ReplayPanelUi {
                    toggle,
                    snapshot: shared,
                }),
                worker: Some(worker),
            }),
        ))
    }

    fn stop(run: LiveRun) {
        let _ = run.stop();
    }

    enum Frame {
        Power(Features),
        Window(WindowFrame),
    }
    type Delivery = (Frame, Discontinuity);

    fn submit_pending(
        run: &LiveRun,
        pending: &mut Option<Delivery>,
        current: &mut ReplayPanelSnapshot,
        wanted: &mut bool,
    ) {
        let status = run.status();
        if status == Status::Ready
            || (status == Status::Starting && matches!(pending, Some((Frame::Window(_), _))))
        {
            if let Some((frame, gaps)) = pending.take() {
                let result = match frame {
                    Frame::Power(frame) => run.submit_with_discontinuity(frame, gaps),
                    Frame::Window(frame) => run.submit_window(frame, gaps),
                };
                if let Err(error) = result {
                    current.state = Stage::Failed(error.to_string());
                    *wanted = false;
                }
            }
        }
    }

    fn drain(
        input: &Subscription<ProcessedSignalBlock>,
        deadline: Option<Instant>,
        mut receive: impl FnMut(&ProcessedSignalBlock, u64),
    ) -> bool {
        for _ in 0..BUS_CAPACITY {
            if deadline.is_some_and(|end| Instant::now() >= end) {
                return false;
            }
            match input.try_recv_with_drops() {
                Ok((block, dropped)) => receive(&block, dropped),
                Err(TryRecvError::Disconnected) => return true,
                Err(TryRecvError::Empty) => return true,
            }
        }
        false
    }

    fn finish_decision(
        eof: Instant,
        now: Instant,
        frame: Option<u64>,
        written: Option<(u64, Instant)>,
        panel: Option<(u64, Instant)>,
    ) -> Option<Option<&'static str>> {
        let Some(frame) = frame else {
            return Some(None);
        };
        let cutoff = eof + EOF_EXCHANGE_BUDGET;
        if panel.is_some_and(|(received, at)| received == frame && at <= cutoff) {
            return Some(None);
        }
        if written.is_some_and(|(sent, at)| sent == frame && at <= eof + EOF_EXCHANGE_BUDGET) {
            if now >= cutoff {
                return Some(Some("Ответ на финальный кадр не получен"));
            }
        } else if now >= eof + EOF_EXCHANGE_BUDGET {
            return Some(Some("Финальный кадр не доставлен"));
        }
        None
    }

    struct Bridge {
        band: Option<core_types::Band>,
        channels: Vec<String>,
        origin_ns: Option<u64>,
        sequence: u64,
        last_time_ns: u64,
    }

    impl Bridge {
        fn new(config: &Config) -> Self {
            let band = config
                .processing
                .bands
                .iter()
                .find(|band| band.name.eq_ignore_ascii_case("mu"))
                .or_else(|| {
                    config
                        .processing
                        .bands
                        .iter()
                        .find(|band| band.name.eq_ignore_ascii_case("alpha/mu"))
                })
                .cloned();
            Self {
                band,
                channels: Vec::new(),
                origin_ns: None,
                sequence: 0,
                last_time_ns: 0,
            }
        }

        fn start(&self, registry: &std::path::Path) -> Result<LiveRun> {
            self.band
                .as_ref()
                .ok_or("В DSP-профиле нет полосы Mu или Alpha/Mu")?;
            if self.channels.len() > 2 {
                return Err("Этап A поддерживает записи с одним или двумя каналами".into());
            }
            plugins::Platform::open(registry)
                .and_then(|platform| platform.start_live(MODULE_ID))
                .map_err(|error| error.to_string())
        }

        fn start_windows(
            &self,
            registry: &std::path::Path,
            config: &Config,
        ) -> Result<(LiveRun, Windows)> {
            let platform = plugins::Platform::open(registry).map_err(|error| error.to_string())?;
            let candidates: Vec<_> = platform
                .list()
                .into_iter()
                .filter(|plugin| {
                    plugin.enabled
                        && plugin.manifest.as_ref().is_some_and(|manifest| {
                            manifest.protocol_version == Some(WINDOW_PROTOCOL_VERSION)
                        })
                })
                .collect();
            let [plugin] = candidates.as_slice() else {
                return Err("Для окон Replay включите ровно один картридж с IPC 2".into());
            };
            let request = plugin
                .manifest
                .as_ref()
                .and_then(|manifest| manifest.capability.as_ref())
                .and_then(|capability| capability.window.clone())
                .ok_or("Картридж IPC 2 не объявил каналы и представления")?;
            let input = replay_windows::input(config, request, &self.channels)?;
            let run = platform
                .start_window_panel(&plugin.id, input.clone())
                .map_err(|error| error.to_string())?;
            Ok((run, Windows::new(input, self.origin_ns.unwrap_or_default())))
        }

        fn convert(
            &mut self,
            block: &ProcessedSignalBlock,
            bridge_drops: u64,
            source_lost: u64,
        ) -> Option<(Features, Discontinuity)> {
            let origin = *self.origin_ns.get_or_insert(block.started_at);
            if self.channels.is_empty() {
                self.channels = block
                    .raw_channels
                    .iter()
                    .map(|channel| channel.id.clone())
                    .collect();
            }
            let band = self.band.as_ref()?;
            let spectrum = block.spectrum.as_ref()?;
            let metrics: Vec<_> = block
                .band_power
                .as_ref()?
                .iter()
                .filter(|power| power.band == band.name && (0. ..=1.).contains(&power.relative))
                .map(|power| Metric {
                    channel_id: power.channel.clone(),
                    band: if band.name.eq_ignore_ascii_case("mu") {
                        "Mu"
                    } else {
                        "Alpha/Mu"
                    }
                    .into(),
                    low_hz: band.low_hz,
                    high_hz: band.high_hz,
                    value: power.relative,
                })
                .collect();
            if metrics.is_empty() || metrics.len() > 2 {
                return None;
            }
            self.sequence += 1;
            self.last_time_ns = self
                .last_time_ns
                .max(spectrum.timestamp_ns.saturating_sub(origin));
            Some((
                Features {
                    frame: self.sequence,
                    time_ns: self.last_time_ns,
                    metrics,
                },
                Discontinuity {
                    source_lost_samples: source_lost,
                    bridge_dropped_blocks: bridge_drops,
                    plugin_dropped_frames: 0,
                },
            ))
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use core_types::{BandPower, ChannelSamples, SpectrumSnapshot};

        #[test]
        fn eof_waits_for_delivery_then_panel_within_the_shared_budget() {
            let eof = Instant::now();
            let ms = |milliseconds| Duration::from_millis(milliseconds);
            assert_eq!(finish_decision(eof, eof, None, None, None), Some(None));
            let written = Some((7, eof - ms(100)));
            let early_panel = Some((7, eof - ms(50)));
            assert_eq!(
                finish_decision(eof, eof, Some(7), written, early_panel),
                Some(None)
            );
            let written = Some((7, eof + ms(500)));
            assert_eq!(
                finish_decision(eof, eof + ms(749), Some(7), written, None),
                None
            );
            let timely = Some((7, eof + ms(749)));
            assert_eq!(
                finish_decision(eof, eof + ms(805), Some(7), written, timely),
                Some(None)
            );
            let late = Some((7, eof + ms(751)));
            for panel in [late, None, Some((6, eof + ms(600)))] {
                assert_eq!(
                    finish_decision(eof, eof + ms(805), Some(7), written, panel),
                    Some(Some("Ответ на финальный кадр не получен")),
                );
            }
            let blocked = Some((6, eof - ms(100)));
            assert_eq!(
                finish_decision(eof, eof + ms(749), Some(7), blocked, None),
                None
            );
            assert_eq!(
                finish_decision(eof, eof + ms(750), Some(7), blocked, None),
                Some(Some("Финальный кадр не доставлен")),
            );
            let slow_write = Some((7, eof + ms(740)));
            assert_eq!(
                finish_decision(eof, eof + ms(750), Some(7), slow_write, None),
                Some(Some("Ответ на финальный кадр не получен")),
            );
        }

        fn block(timestamp: u64) -> ProcessedSignalBlock {
            ProcessedSignalBlock {
                sequence: timestamp,
                started_at: timestamp,
                sample_rate_hz: 250.,
                raw_channels: ["C3", "C4"]
                    .into_iter()
                    .map(|id| ChannelSamples {
                        id: id.into(),
                        device: "fixture".into(),
                        samples: Vec::new(),
                    })
                    .collect(),
                filtered_channels: vec![],
                sample_metadata: vec![],
                channel_quality: vec![
                    core_types::SignalQuality::Good,
                    core_types::SignalQuality::Unknown,
                ],
                spectrum: Some(SpectrumSnapshot {
                    timestamp_ns: timestamp + 250,
                    frequencies: vec![],
                    channels: vec![],
                }),
                band_power: Some(vec![BandPower {
                    channel: "C3".into(),
                    band: "Alpha/Mu".into(),
                    absolute: 2.,
                    relative: 0.5,
                    smoothed: 1.,
                    baseline_change_pct: None,
                    asymmetry: None,
                    segment_id: 0,
                    quality_status: core_types::SignalQuality::Good,
                }]),
                flags: vec![],
                lost_samples: 0,
                invalid_samples: 0,
                outliers: 0,
                skew_ms: None,
            }
        }

        #[test]
        fn shared_gap_follows_buffered_data_and_reaches_each_bridge_recipient() {
            let mut bus = Broadcast::default();
            let subscription = bus.subscribe(1);
            let mut bridge = Bridge::new(&Config::default());
            bus.publish(block(1_000));
            bus.publish(block(2_000));
            let (before, drops) = subscription.try_recv_with_drops().expect("buffered block");
            let (frame, gaps) = bridge.convert(&before, drops, 0).expect("first estimate");
            assert_eq!(gaps.bridge_dropped_blocks, 0);
            assert_eq!(frame.time_ns, 250);
            assert_eq!(frame.metrics.len(), 1);
            assert_eq!(frame.metrics[0].channel_id, "C3");
            assert_eq!(frame.metrics[0].value, 0.5);
            bus.publish(block(3_000));
            let (after, drops) = subscription.try_recv_with_drops().expect("after overflow");
            let (frame, gaps) = bridge.convert(&after, drops, 4).expect("next estimate");
            let deliveries = [(frame.clone(), gaps), (frame, gaps)];
            for (frame, gaps) in deliveries {
                assert_eq!(frame.time_ns, 2_250);
                assert_eq!(gaps.bridge_dropped_blocks, 1);
                assert_eq!(gaps.source_lost_samples, 4);
                assert_eq!(gaps.plugin_dropped_frames, 0);
            }
        }
    }
}
